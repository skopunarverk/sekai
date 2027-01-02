# Sekai 界面架构与人机交互（HCI）统一规范设计规格

日期：2026-12-18<br />
状态：**已冻结（跨里程碑 UI 与人机交互单一事实源）**<br />
上位：`AGENTS.md`（极简哲学、DRY 与唯一事实源、高内聚低耦合、功能模块正交、出处纪律、验收纪律）；<br />
关联规格：`docs/superpowers/specs/2026-09-30-phase-a-authoring-loop-design.md`；<br />
`docs/superpowers/specs/2026-10-26-site-climatology-export-design.md`；<br />
`docs/superpowers/specs/2026-11-03-world-truth-scope-design.md`；<br />
`docs/superpowers/specs/2026-12-14-world-authoring-sculpt-design.md`；<br />
`docs/superpowers/specs/2026-12-15-world-setting-wonder-packs-design.md`。

---

## 1. 背景与设计目标

随着自然气候诊断、M1–M6 人文地理、M3b 矿藏商路、球面地形塑形（`src/ui/terrain_sculpt.rs`）、曲线嵌字与原地改名（`src/ui/cartography.rs`）以及世界观规则包奇观志（`src/ui/wonders.rs`）等里程碑快速合入，工作台在交互层积累了七项结构性裂痕：

1. **双检视器分裂**：左侧边栏原第三标签页与右侧检视栏同时渲染聚落、路线与单元格摘要，违反唯一事实源（SSOT）并增加用户的视线往返成本。
2. **Tier-1 工具栏四重语义混装**：视图模式、互斥专题底图、可多选半透明叠层与作者编辑工具混排在同一水平层级，切换 `政权` / `文化` 会意外覆盖当前专题底图字段，点击 `素图` 也无法一键净空残余半透明叠层与矿点。
3. **顶栏构建卡片宽度挤压**：构建进度组件调用 `set_width(available_width)` 抢占水平剩余空间，在紧凑视口下将顶栏右侧面板开关、搜索、语言与主题按钮挤出可视区；同时全屏加载页 `show_world_loading` 缺乏直达取消控件。
4. **浮动窗硬编码越界与画布浮层互盖**：部分 `egui::Window` 采用硬编码大横坐标（如 `x = 1270.0`），在最小支持视口 `1280×720` 下越界裁切；画布顶部未应用塑形横幅与嵌字落点提示条固定同坐标导致重叠。
5. **`Esc` 穿透误清状态**：多个弹窗、工具草稿与画布钉选在同一帧各自轮询 `Key::Escape`，按一次 `Esc` 关闭浮窗时会穿透清空底层塑形模式或已钉选实体。
6. **AccessKit 无障碍语义缺失**：`src/ui/theme.rs` 中的自绘芯片与分段标签仅分配指针区域而未声明 `Response::widget_info`，读屏器与辅助技术无法识别控件角色、名称与选中状态。
7. **`EnUs` 双语漏译与宿主壳色差**：部分后增面板、校验提示及 Web 启动页 `index.html` 残留单语中文文案，且 `index.html` 预加载背景色仍停留在旧版暖羊皮纸色而非现行工作室色板。

### 设计目标

在最小逻辑视口 `1280×720`（`MIN_NATIVE_VIEWPORT_INNER_SIZE`）至高分屏 DPI 缩放环境下，确立并冻结统一的跨模块 UI 与 HCI 契约，坚守三项核心准则：

- **科学诚实（Scientific Honesty）**：真值层读数、派生 `L{k}` 叶片细节、`未解析细节` 边界徽章、未应用塑形预览草稿与已原子发布世界在界面上严格区分，点击读数与显示同源。
- **低认知负荷（Low Cognitive Load）**：空间分区职责单一、工具栏状态机正交可预测、键盘焦点与 `Esc` 退出逐层可逆。
- **单一事实源（SSOT）**：每个交互职责只归属一处面板；一切颜色 Token 只归属 `src/view/palette.rs`；一切用户可见文案只经双语本地化出口驱动。

---

## 2. 五区工作台空间架构与单一检视器权威

Sekai 采用固定五区工作台架构（Top Bar / Left Studio Sidebar / Central Map-Globe Canvas / Right Region Inspector / Bottom Live-Hover Status Strip），各区职责互不重叠：

```text
┌──────────────────────────────────────────────────────────────────────────────────────┐
│ Top Bar: 品牌 · 文件/编辑 · 关于/奇观志 │ 紧凑行内构建进度+取消 │ 栏开关·搜索·中/EN·主题 │
├────────────────────┬────────────────────────────────────────────┬────────────────────┤
│ Left Studio Sidebar│ Central Single Canvas (2D Projection / 3D) │ Right Region       │
│  [1] 世界生成      │  ├─ Tier-1 正交工具栏 (A / B / C / D 四组)  │ Inspector          │
│  [2] 图层投影      │  ├─ Tier-2 按需上下文子栏（季节/流场/塑形） │ (唯一详查事实源)   │
│  [3] 站点导出      │  ├─ 顶部中轴动态防撞提示堆叠区              │ 城市/路线/政权/商路│
│                    │  └─ 图例与可隐藏制图署名角标                │ 派生叶片与专题卡片 │
├────────────────────┴────────────────────────────────────────────┴────────────────────┤
│ Bottom Status Strip: 实时悬停快览 (LiveHover 经纬度/海拔/气候/归属) · 视口与帧率诊断  │
└──────────────────────────────────────────────────────────────────────────────────────┘
```

### 2.1 顶栏（Top Bar）与全屏加载取消契约

- **左侧功能区**：品牌徽标（`paint_brand_mark`）、项目菜单（`文件`、`编辑`，原生桌面端标注快捷键）、全局非模态参考窗入口（`关于`、`奇观志`）。
- **中部紧凑行内构建状态**：后台生成进行中时，仅以紧凑自适应宽度胶囊展示阶段文案、耗时与「取消」按钮；**严禁**在顶栏水平流式布局内调用 `set_width(available_width)` 吞噬右侧控件空间。
- **右侧工作区开关**：采用右对齐布局稳定承载 `参数栏`（左栏显隐）、`检视栏`（右栏显隐）、`搜索地名`（标注 `Ctrl+K`）、语言切换（`中文 | EN`）与主题切换（`浅色 | 深色`），在 `1280×720` 下必须完整可点、无截断。
- **全屏加载视图直达取消**：当尚无已发布世界、中央工作区渲染全屏 `show_world_loading` 时，加载视图自身必须在进度说明下方直接提供独立的「取消」按钮，并响应指针按下即刻触发构建取消（避免动画重绘帧吞掉单次点击释放事件）。

### 2.2 左栏（Studio Sidebar）：三项正交输入与导出标签页

左栏固定收敛为 3 个职责正交的顶层分段标签页（`segmented_group` + `segmented_tab`）：

1. **`世界生成`（World Build）**：世界来源、质量档位、根种子、地形初态参数、世界观预设快捷入口、矿藏配置（`mineral_panel`）、项目脏状态与当前已发布世界全局摘要（含逐月全球汇流与水热闭合摘要）。
2. **`图层投影`（Layers & Projection）**：2D 投影种类（`SphericalProjectionKind`）、中央经线、全量已注册字段目录（`FieldCatalog`）检索与流场显示速度控制（明确标示非物理时间）。
3. **`站点导出`（Site Export）**：原 `选中站点` 标签页正式重聚焦并更名为 `站点导出`，专职承载 `SiteClimatologyPanel` 的区域采样足迹预览、推荐气候锚点、12 个月气象/蒸散辐射/沿海海洋表以及带产物指纹的 V4 JSON 导出；**不再重复渲染第二套城市、路线或普通单元格检视档案**。

### 2.3 右栏（Region Inspector `区域检视`）：唯一实体与区域详查事实源

- **单一详查权威**：右栏 `区域检视` 是全应用唯一的地图点选实体与区域详查面板，统一承载：
  - **聚落档案**：城市等级、人口/腹地指标、所属政权与文化、原地改名入口及 M6 局部地形城图打开按钮；
  - **交通路线与边读数**：M2 陆路等级、M3a 内河/海运航道、关隘及格元边通量/诊断读数；
  - **政权与文化档案**：主权政权、首都、生态文化圈与自然地理州归属；
  - **资源商路（M3b）明细**：矿藏赋存、矿业支线、跨国战略商路货流与咽喉节点；
  - **位置与地形（LOD 真值诚实契约）**：经纬度、真值层格元高程/水体归属、拾取方向对应的 `L{k}` 派生细床叶片读数（`SphericalDerivedPick`），以及窄海峡/微岛等小于真值层尺度的 `未解析细节` 提示徽章；
  - **自然与人文专题卡片**：随当前世界可用数据展开的气候、水文、植被与宜居度读数。
- **清除选中的原子同步契约**：无论是点击右栏顶部的「清除」按钮，还是在画布交互层按 `Esc` 取消选中，必须经单一状态清理入口**原子同步清空** `pinned_probe`、`selected_entity`（`SphericalCanvasAction::SelectEntity(None)`）与 `picked_direction`（`SphericalCanvasAction::SetPickDirection(None)`），杜绝画布钉选环残留或面板读数半清空。

### 2.4 中央画布与底状态栏（点击锁定 vs 实时悬停解耦）

- 中央单画布统一承载 2D 投影地图与 3D 球体，切换视图不丢失当前字段、叠加层与选中实体。
- 底部状态栏左侧专职承载指针移动时的实时悬停快览（`LiveHover`，`format_bottom_hover_summary`），使高频鼠标扫掠读数与右栏点击锁定详查解耦（用户仍可在右栏显式开启「跟随悬停」模式）。

---

## 3. 画布工具栏（Tier-1 / Tier-2）正交状态机规范

### 3.1 Tier-1 主工具栏四分组结构

画布顶部 Tier-1 工具栏必须按交互语义严格划分为四个视觉与逻辑隔离的控件组，组间以垂直分隔线隔开：

| 分组 | 组内控件 | 状态机语义 |
| --- | --- | --- |
| **(A) 视图模式组** | `平面` / `球体`（`SphericalViewMode`） | 二选一互斥分段开关，仅切换相机与渲染投影器，不改变任何底图或叠层状态。 |
| **(B) 互斥专题底图组** | `素图` + 单选专题芯片（`高程`、`构造`、`矿藏`、`宜居度`、`柯本`、`植被`、`气温`、`降水`、`风场`、`洋流`、`辐射`） | **单选互斥状态机**：任一时刻至多一个专题底图处于激活态（`thematic_fill_active = true` + 对应 `FieldId` / 矢量主专题）；再次点击当前已激活的专题芯片即退回 `素图`（`thematic_fill_active = false`）。 |
| **(C) 独立叠加与制图要素组** | `政权`、`文化` 快速叠层芯片 + `叠加` 多选弹窗 + `要素` 菜单 | **正交叠加状态机**：`政权` 与 `文化` 作为高频半透明复合叠层（`CompositeOverlayLayer`）独立开关，**严禁篡改或覆盖 (B) 组当前选中的专题底图字段**。`叠加` 管理全部 16 项半透明数据叠层与共享不透明度；`要素` 管理海岸线、河流、等值线、山影、经纬网、国界、道路、航道、聚落、关隘、地名、矿点与署名角标。 |
| **(D) 图幅动作与作者工具组** | `导出地图`、`塑形`、`标注` | 独立动作菜单与非模态创作工具窗开关，开启 `塑形` 或 `标注` 不隐式篡改用户的专题观测组合。 |

### 3.2 `素图` 一键净空与 `矿藏` 矿点对称恢复规则

1. **`素图` 一键净空契约**：
   - 当没有任何专题底图激活、但画布仍残留活跃半透明复合叠层（如 `政权`、`文化` 或气候叠层）或遗留矿点符号时，`素图` 芯片不得伪装成“已处于纯净素图”，或必须在点击 `素图` 时一键清除专题底图、清空全部 `CompositeOverlayLayer` 并收回非显式锁定的专题附属矿点，使创作者任何时候点击一次 `素图` 即可确定性回到纯净海陆水系底图。
2. **`矿藏` 专题与矿点显隐的对称恢复**：
   - 点击 `矿藏` 专题芯片进入矿产分布底图时，系统自动临时呈现矿藏符号层以便对照矿带与矿点；当用户从 `矿藏` 切换到其他专题底图或退回 `素图` 时，矿点显隐必须**对称恢复**到进入 `矿藏` 前的用户设置值——除非用户在 `要素` 菜单中显式单独勾选了矿点常驻显示。

### 3.3 Tier-2 按需上下文子栏

- 仅当当前激活的专题底图或复合叠层涉及季节月份（1–12 月滑块与播放按钮）、矢量流场（暂停/速度/密度）、复合叠层（共享不透明度滑块与一键清空）或塑形模式（笔刷类型、作用阶段、半径/强度）时，才在 Tier-1 下方展开对应的紧凑 Tier-2 子栏；无关状态下零占位。

---

## 4. 焦点栈、`Esc` 逐层消费与桌面键盘快捷键规范

### 4.1 标准桌面生产力快捷键

所有快捷键仅在无冲突文本输入框聚焦（`!ctx.wants_keyboard_input()`，修饰键组合按平台桌面惯例放行非编辑冲突项）时生效，并在顶栏菜单项与按钮悬停提示中显式标注热键：

| 快捷键 | 动作 | 适用范围与约束 |
| --- | --- | --- |
| `Ctrl+N` | 新建默认世界配方 | 原生桌面端（含未保存脏状态确认拦截） |
| `Ctrl+O` | 打开 `.sekai.json` 配方文件 | 原生桌面端系统文件对话框 |
| `Ctrl+S` | 保存当前配方 | 原生桌面端（已有路径直接写盘，无路径转另存为） |
| `Ctrl+Shift+S` | 配方另存为 | 原生桌面端系统保存对话框 |
| `Ctrl+Z` | 撤销上一步作者参数/笔划/规则变更 | 桌面与 Web（`AuthoringSession::undo`） |
| `Ctrl+Shift+Z` / `Ctrl+Y` | 重做下一步作者变更 | 桌面与 Web（`AuthoringSession::redo`） |
| `Ctrl+K` | 打开/聚焦地名与名录搜索窗 | 已发布球面世界可用时，自动聚焦搜索输入框 |
| `[` / `]` | 缩小 / 放大球面塑形笔刷测地半径 | 仅当 `塑形` 模式处于激活态且无文本输入聚焦时 |

### 4.2 `Esc` 单帧单层消费契约

全局 `Escape` 处理必须统一经 `egui::InputState::consume_key(Modifiers::NONE, Key::Escape)` 按严格自顶向下焦点优先级求值；**每一帧至多由最高优先级的一个活跃层消费一次 `Esc`**，一旦某层消费立即终止后续判断，严禁穿透：

1. **正在聚焦编辑的参数或矿藏文本输入**：释放输入框键盘焦点（或放弃未提交的临时行内编辑），不关闭任何窗口。
2. **项目模态确认 / 路径弹窗**：取消未保存更改确认框、旧版本升级确认框或路径输入模态框。
3. **`关于` 弹窗**：关闭 `关于` 窗口。
4. **地名与名录搜索窗（`place_search`）**：关闭搜索窗口。
5. **局部地形城图窗（`city_plan`）**：关闭当前打开的 M6 局部城图窗口。
6. **导入轮廓 / 高度图窗（`show_imported_mask_window`）**：取消/关闭外部掩码导入配置窗口。
7. **曲线嵌字与原地改名窗（`cartography`）**：若当前处于画布曲线嵌字落点拾取子模式，第一次 `Esc` 仅退出落点子模式并保留窗口；非落点子模式下再按 `Esc` 关闭 `标注` 窗口。
8. **奇观志窗（`wonders`）**：若当前处于新建/编辑自定义奇观表单草稿或导入 JSON 文本框子态，第一次 `Esc` 仅退出编辑草稿回到名录视图；名录态下再按 `Esc` 关闭 `奇观志` 窗口。
9. **中央画布交互态**（按三级子优先级递进）：
   - 9a. 若正在拖拽塑形笔刷笔划，取消当前未落盘笔划；
   - 9b. 否则若处于 `塑形` 编辑模式，退出 `塑形` 模式（保留已提交笔划草稿横幅，不误删作者已画笔划）；
   - 9c. 否则若存在已钉选实体或探针（`pinned_probe` / `selected_entity` / `picked_direction`），原子清空全部选中态。

---

## 5. 浮动窗口自适应锚定与画布浮层防撞规范

### 5.1 最小视口 `1280×720` 安全区锚定契约

- 所有浮动 `egui::Window`（`搜索地名`、`局部城图`、`奇观志`、`塑形`、`导入轮廓图`、`标注`、`关于` 等）必须以 `ctx.available_rect()`（扣除顶栏、底栏与当前展开的左/右侧边栏后的中央工作区安全矩形，或经 `egui::Window::constrain_to(ctx.screen_rect())` 约束的全屏可视矩形）计算 `default_pos` 与 `max_size`。
- **严禁**硬编码可能超出 `1280×720` 视口的绝对像素坐标（例如 `default_pos([1270.0, ...])` 或固定宽高超过可用工作区 `90%`）。
- 当视口缩放或用户折叠/展开左右侧栏导致窗口原位置越出 `screen_rect` 时，`constrain_to` 必须保证标题栏与关闭按钮始终留在可交互视口内。

### 5.2 画布顶部中轴提示浮层动态堆叠契约

- 画布中央顶部中轴区域可能同时出现多个状态提示条（例如：`地形编辑草稿（尚未应用）` 操作横幅、`曲线嵌字落点拾取提示条` 等）。
- 所有挂载于画布顶部中轴的浮层必须共享一个自上而下累加的垂直偏移游标 `top_center_offset_y`（起始留出 Tier-1 与活跃 Tier-2 工具栏底部间距）：前一个活跃横幅绘制完成后，将其真实分配高度加上固定垂直间距累加至游标，后一个浮层据此下移排布，**严禁多个浮层各自硬编码同一 `rect.top() + C` 常量互相遮盖**。

---

## 6. 视觉 Token SSOT、图形-底图对比度与无障碍契约

### 6.1 颜色 Token 唯一事实源（`src/view/palette.rs`）

- 遵循 `AGENTS.md` 第 2 条事实源分工：一切 UI 主题色（`UI_THEME_LIGHT`、`UI_THEME_DARK`）、全屏加载色板（`WORLD_LOADING_PALETTE_LIGHT`、`WORLD_LOADING_PALETTE_DARK`）、品牌徽标（`BRAND_MARK_DARK`）、地图地名墨色与微晕（`PlaceLabelColors`）、矿藏与商路符号、塑形笔刷圆环、嵌字贝塞尔引导线及 M6 局部城图色板（`CITY_PLAN_PALETTE`）**必须且只能**在 `src/view/palette.rs` 中定义。
- `src/ui/*` 下所有模块只允许通过 `ui::theme::{palette, palette_for_ctx, rgb, rgba, blend, DomainAccent}` 或 `crate::view::palette` 导出的具名语义常量取色；**禁止**在 `src/ui/*` 中书写裸 `Color32::from_rgb`、`Color32::from_rgba_unmultiplied`、`Color32::from_gray` 或十六进制颜色字面量（测试断言夹具除外）。
- **Web 宿主壳零闪烁同步**：`index.html` 的 `<meta name="theme-color">` 与 `body` 浅色/深色媒体查询背景及前景色必须与 `UI_THEME_LIGHT` / `WORLD_LOADING_PALETTE_LIGHT` 和 `UI_THEME_DARK` / `WORLD_LOADING_PALETTE_DARK` 的工作室背景与主墨色严格一致，消除 WASM 首帧挂载前的暖/冷色跳变。

### 6.2 图形-底图明度对比度（WCAG 2.2 AA & 制图注记自适应）

1. **界面文本对比度**：`UI_THEME_LIGHT` 与 `UI_THEME_DARK` 中正文（`ink_primary`、`ink_secondary`）及辅助说明文本（`ink_muted` 在可读标签场景）相对于所属面板/卡片背景（`panel_bg`、`card_bg`、`widget_bg`）的相对亮度对比度必须满足 **WCAG 2.2 SC 1.4.3 AA 级标准（正文 ≥ 4.5:1，大号标题与非文本交互边界 ≥ 3.0:1）**。
2. **地图地名注记（M5）底图自适应对比**：
   - 在深色地形山体浮雕、深海测深或高饱和专题底图上，地名注记采用高明度暖象牙/雾青色字墨配半透明深浓咖啡/深渊微晕（暗底亮字）；
   - 当切换至浅色羊皮纸海陆 `素图` 底图（`!thematic_fill_active && !smooth_relief_visible` 等高明度浅底呈现态）时，`place_label_colors` 必须自动切换为**深岩墨/深海蓝字墨配半透明亮羊皮纸微晕（亮底深字）**，确保陆地聚落、政权与海域注记在浅色素图上清晰可辨、绝不“白字融白底”。

### 6.3 AccessKit 无障碍语义与指针反馈契约

- `egui` 原生内置 `AccessKit` 树导出，但凡在 `src/ui/theme.rs` 中通过 `allocate_exact_size` + `painter` 自绘的交互原语（包括 `domain_chip`、`segmented_tab`、`soft_pill` 与 `status_pill`）：
  1. **必须调用 `response.widget_info(...)`**：交互型芯片/开关注册 `WidgetInfo::selected(WidgetType::Button, enabled, selected, label)`（或分段标签语义），只读状态胶囊 `status_pill` 注册 `WidgetInfo::labeled(WidgetType::Label, text)`；
  2. **指针悬停反馈**：所有可用态（`enabled == true`）可点击自绘芯片与按钮在指针悬停时统一设置 `on_hover_cursor(egui::CursorIcon::PointingHand)`，禁用态保持默认光标并降低对比度以传达不可交互语义。

---

## 7. 双语（`ZhCn` / `EnUs`）零遗漏契约

- **单一本地化驱动**：所有用户可见的顶栏菜单、工具栏芯片、Tier-2 子栏、左栏三标签页、右栏 `区域检视`、底栏 `LiveHover`、浮动工具窗（`搜索地名`、`局部城图`、`奇观志`、`塑形`、`导入轮廓图`、`标注`、`关于`）、全屏加载视图、画布图例、校验/错误提示与原生文件对话框标题，必须全部经 `crate::ui::i18n::{tr, tr_lang, is_english}` 或 `src/ui/field/localization.rs` 注册表本地化函数驱动。
- **零跨语种硬编码泄漏**：
  - 在 `UiLanguage::EnUs` 模式下，任何界面控件、表头、单位说明、状态徽章或错误横幅**不得残留未翻译的中文字符**；
  - 在 `UiLanguage::ZhCn` 模式下，除通用国际科学单位（`m`、`°C`、`mm/day`、`W/m²`、`m³/s`、`px`）与专有格式名（`PNG`、`SVG`、`JSON`、`Equal Earth`、`Sekai`）外，界面操作文案统一使用规范简体中文。
- **显式豁免边界（仅限两类，不得扩大）**：
  1. **地图专名双语并列或拉丁音系拼写**：M5 地名系统生成的文化音系拉丁专名，以及语言切换按钮自身的自指标签（`中文` / `EN`）；
  2. **字段契约技术标识符**：`show_field_inspector` 等技术检视区以等宽字体显式展示的稳定字段 Schema ID（格式 `namespace.name@version`）。
- **Web 预加载壳双语并列**：在 WASM 尚未启动、用户语言偏好尚未读取前的 `index.html` 静态加载态、跨源隔离激活态与 WebGPU 不可用提示中，统一采用「简体中文主文案 + `<p class="sub">` 英文副标题」双语并列呈现。

---

## 8. 每项承重技术的出处

| 承重技术与交互机制 | 学术 / 工业界标准出处 | 对应模块与契约 |
| --- | --- | --- |
| 系统状态可见性、单一检视器一致性、防错与逐层可逆退出（10 Usability Heuristics: Visibility of system status; Consistency and standards; Error prevention; User control and freedom） | Nielsen (1994), *Usability Engineering*, Morgan Kaufmann / Nielsen Ten Usability Heuristics | §2 五区工作台与右栏唯一检视器、§2.1 紧凑构建进度与全屏直达取消、§3 正交工具栏、§4.2 `Esc` 逐层可逆退出 |
| 文本相对亮度对比度（SC 1.4.3 Contrast Minimum ≥ 4.5:1）、全键盘可达与无焦点陷阱（SC 2.1.1 Keyboard, SC 2.1.2 No Keyboard Trap）、交互动画可控（SC 2.3.3 Animation from Interactions）、无障碍角色/名称/状态暴露（SC 4.1.2 Name, Role, Value） | W3C WAI-ARIA 1.2 (2023) & W3C WCAG 2.2 (2023)；经 `egui` 内置 `AccessKit` 跨平台无障碍树落地 | §4 键盘快捷键与 `Esc` 消费栈、§6.2 `UI_THEME_LIGHT` / `UI_THEME_DARK` 对比度、§6.3 `Response::widget_info` 原语契约 |
| 桌面端标准文件/编辑快捷键映射、非模态工具窗视口安全约束与分层 `Escape` 解散规范 | Apple *Human Interface Guidelines* (Keyboards / Modality / Panels) & Microsoft *Windows App SDK / Fluent Design Guidelines* (Keyboard Accelerators & Transient UI Dismissal) | §4.1 `Ctrl+N/O/S/Shift+S/Z/Y/K` 热键、§4.2 九级 `Esc` 优先级、§5.1 `1280×720` 安全区锚定与 `constrain_to` |
| 浅色素图与深色山体阴影浮雕底图上的图形-底图（Figure-Ground）明度分离及制图注记微晕（Micro-Halo）可读性原则 | Imhof (1975), *Cartographic Relief Presentation* (*Kartographische Geländedarstellung*; English ed. Walter de Gruyter) & Brewer (2016), *Designing Better Maps: A Guide for GIS Users* (2nd ed., Esri Press) | §3.2 `素图` 净空与专题分层、§6.1 `src/view/palette.rs` 制图色板 SSOT、§6.2 M5 地名注记亮底深墨/暗底亮象牙自适应微晕 |
| 点状地物多方位候选标注（8-Position Point-Feature Label Placement）与统一网格碰撞避让 | Imhof (1975), "Positioning Names on Maps", *The American Cartographer* 2(2): 128–144 & Christensen, Marks & Shieber (1995), "An Empirical Study of Algorithms for Point-Feature Label Placement", *ACM Transactions on Graphics* 14(3): 203–232 | §9 修订：奇观徽章与 M5 底图地名双向碰撞避让 |

---

## 9. 修订记录（2026-12-20）：子工具条渐进披露与奇观-地名双向避让

### 9.1 Tier-2 上下文子栏渐进披露（Progressive Disclosure）

- **问题成因**：此前 `show_contextual_subribbon` 将 `show_flow_controls` 设为 `!is_tectonics`，并将 `show_human_overlays` 绑定到 `has_human_composite`，导致在 `素图`、`柯本`、`植被` 以及仅开启 `政权` / `文化` 疆域叠层时，画布上方仍常驻一行与当前视图无关的 `流场（表层风 / 高空急流 / 表层洋流）` 或 `人文叠层（陆路阻力）` 子栏，挤占地图有效高度。
- **修订契约**：
  1. `流场` 子区仅在大气/海洋/温雨季节视图（`风场`、`洋流`、`气温`、`降水` 或相关环流半透明叠层激活）及**任一矢量流场叠层已激活**时展开；
  2. `人文叠层（陆路阻力）` 子区仅在 `宜居度` 物理视图或**陆路阻力边叠层已激活**时展开；
  3. 在 `素图`、`柯本`、`植被` 及纯 `政权` / `文化` 疆域视图下（且未激活矢量/边叠层时），Tier-2 子工具条完全折叠为 `0 px`；
  4. 为保持任意底图下的一键可达性，Tier-1 `要素（Layers）` 弹出菜单内补充 `矢量与网络叠层` 快捷开关（`表层风`、`高空急流`、`表层洋流`、`陆路阻力`）；一旦开启，对应激活胶囊同步浮现于 Tier-2 以便直观指示当前状态并支持一键关闭（Nielsen 1994：渐进披露与系统状态可见性）。

### 9.2 奇观徽章与底图地名双向碰撞避让

- **问题成因**：`paint_spherical_place_labels`（M5 地名排布器）与 `WonderWindow::paint` 各自维护独立的局部碰撞结构，导致城际星门（`CityPair`，与宿主城市同址）及干道/极值奇观的徽章与标题频繁同政权名、聚落名互相叠印；且在暗色工作台配浅色羊皮纸 `素图` 时，奇观标题误随 UI 外框主题取浅白字色。
- **修订契约**：
  1. **奇观徽章先行入网**：当奇观图层可见时，先投影可见奇观徽章（及选中奇观的起讫端点徽章）生成画布局部障碍矩形并注入 `place_map_labels_with_obstacles` 的 `CollisionGrid`；若聚落点位于奇观徽章内（如 `CityPair` 宿主城市），聚落标注锚点半径自动外扩至奇观徽章外沿，使城市名与奇观徽章互不压盖；
  2. **已排地名反向约束奇观 8 方位候选**：`PlacedMapLabels` 导出紧致包围盒（水平行包围盒与曲线逐字包围盒）连同可见聚落点位一并注入奇观标题排布器；奇观标题按 Imhof (1975) / Christensen et al. (1995) 扩展为 8 方位候选（东、西、北、南、东北、西北、东南、西南），自动避让已排政权/海域/山河/城市名；
  3. **悬停与选中保底可读**：全局极低缩放高密度拥挤处若未选中奇观的 8 方位均无净空，静态标题自动退让隐藏（保留可点击徽章），指针悬停或选中该奇观时以高对比底板浮现完整标题；奇观标题字墨与微晕统一复用 `place_label_colors_for_backdrop` 适配羊皮纸浅底与深色专题底图。
