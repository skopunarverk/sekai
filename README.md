<div align="center">
  <img src="assets/icon-256.png" alt="Sekai Logo" width="76" height="76" />
  <h1>Sekai</h1>
  <p><strong>使用 Rust、egui 与 wgpu 构建的球面幻想世界地图生成器</strong></p>
  <p>
    以单一已验证自然世界产物驱动 2D 等面积投影与 3D 球体：涵盖球面地形、风驱大洋环流、12 个月季节气候、流域水文与潜在植被带，面向世界观设定、跑团与独立游戏创作。
  </p>
  <p>
    <a href="https://skopunarverk.github.io/sekai/"><strong>在线体验（WebGPU）</strong></a>
    &nbsp;·&nbsp;
    <a href="https://github.com/skopunarverk/sekai/releases"><strong>下载桌面版（Releases）</strong></a>
    &nbsp;·&nbsp;
    <a href="docs/SHOWCASE.md"><strong>作品墙</strong></a>
    &nbsp;·&nbsp;
    <a href="#本地运行与构建"><strong>本地构建</strong></a>
    &nbsp;·&nbsp;
    <a href="#工程验证与文档"><strong>设计规格</strong></a>
  </p>
  <p>
    <a href="https://github.com/skopunarverk/sekai/actions/workflows/rust.yml"><img src="https://github.com/skopunarverk/sekai/actions/workflows/rust.yml/badge.svg" alt="CI" /></a>
    <a href="https://github.com/skopunarverk/sekai/actions/workflows/pages.yml"><img src="https://github.com/skopunarverk/sekai/actions/workflows/pages.yml/badge.svg" alt="GitHub Pages" /></a>
    <a href="LICENSE-AGPL-3.0"><img src="https://img.shields.io/badge/license-AGPL--3.0--only-blue.svg" alt="License: AGPL-3.0-only" /></a>
  </p>
</div>

<p align="center">
  <img src="docs/images/readme-hero-equal-earth.png" alt="Sekai Equal Earth 全球地形图、Imhof 山体阴影与右侧实时悬停检视栏（浅色主题）" width="100%" />
  <br />
  <sub>Equal Earth 等面积投影全局视图：Imhof 山体阴影、河网与 0 °C 冰冻线，以及右侧实时悬停检视栏（浅色主题）。</sub>
</p>

> Sekai 的产品定位是**可复现、可检查的最终当前态自然世界地图生成器**，而非历史回放或预测级气象模拟器。

## 界面一览

<table>
  <tr>
    <td width="50%" align="center">
      <img src="docs/images/readme-3d-globe-dark.png" alt="Sekai 3D 球体视图与深色主题" width="100%" />
      <br />
      <sub><strong>3D 球体与深色主题</strong>：2D 与 3D 共享同一份已验证球面产物，同步展示地形高程、河系、海深与实时检视读数。</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/images/readme-climate-overlays.png" alt="Peel (2007) 柯本气候带与行星表层风场" width="100%" />
      <br />
      <sub><strong>柯本气候带与行星风场</strong>：15 类 Peel (2007) 柯本气候分区叠加三圈表层风场矢量与实时气候水文指标。</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="docs/images/readme-ocean-currents-dark.png" alt="Stommel 暖寒流海温异常与表层洋流" width="100%" />
      <br />
      <sub><strong>暖／寒流与大洋环流</strong>：基于 Stommel 风驱环流求解海温纬向异常与表层洋流，清晰区分西边界暖流与东边界寒流。</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/images/readme-coastline-lod.png" alt="放大海岸线连续 LOD 细化与流域水系" width="100%" />
      <br />
      <sub><strong>海岸线连续 LOD 与流域细节</strong>：放大视图按真实床面与海洋连通查询细化峡湾、岛链、入海河口与陆架水深。</sub>
    </td>
  </tr>
</table>

## 在线体验（公开预览版）

- **线上地址**：<https://skopunarverk.github.io/sekai/>（由 GitHub Pages 自动构建部署）
- **浏览器要求**：桌面端支持 WebGPU 的浏览器（Chrome / Edge 113+，通过 HTTPS 访问）
- **运行机制**：以多线程 WebAssembly（`+atomics`、Web Workers + Rayon）与 WebGPU 运行；首次打开会注册 Service Worker 以启用跨源隔离多线程环境并自动刷新一次。

| 能力 | 网页版（WebGPU + WASM） | 原生桌面版（Windows / macOS / Linux / Steam） |
| --- | --- | --- |
| 启动方式 | 浏览器即开即用，免安装 | Steam / Releases 免配置运行，或 `cargo run --release` |
| 世界生成与 2D/3D 制图 | 多线程 Web Workers + WebGPU 渲染 | 原生多线程 + wgpu，生成速度更快 |
| 界面语言 | 中 / 英双语一键切换（自动识别浏览器语言） | 中 / 英双语一键切换（自动识别系统语言） |
| 配方文件（`.sekai.json`） | — | 原生系统文件对话框打开／保存、撤销／重做 |
| 成图与引擎数据导出 | 矢量 SVG / V4 JSON 复制到剪贴板 | 3072 px 高清 PNG、矢量 SVG、16-bit 高度图+水体遮罩、城图 PNG/SVG、V4 JSON（默认写入 `Documents/Sekai/`） |

## 核心能力（自然世界底座）

### 球面地形与 2D / 3D 同源呈现

- 默认采用 **Civ Atlas 地形初态 + Sekai 气候与水文**，支持调节根种子、来源请求格数、板块数、大陆数、初态陆地比例、造山强度、初态温度偏移、初态雨量倍率、大陆聚集、破碎度、硬度与南北偏向；同时保留旧 Formation / Foundation 地形来源以兼容既有配方。
- **Equal Earth 等面积投影**、**等距圆柱投影**与 **3D 球体**读取同一份已验证产物。放大视图时，海岸线与高程按真实床面和海洋连通查询连续细化，地图着色、地形拾取与河口展示共用同一数据源。

### 快速诊断气候与流体精算双档

- **草稿档／标准档**在来源 Voronoi 格网上直接求解快速诊断气候（`DiagnosticSeasonalV1`）：涵盖 Stommel 风驱大洋环流（暖西边界流与冷东边界流）、12 个月周期季节能量平衡与冰雪反照率反馈、三圈行星风带与海陆热力季风反转、Bolton–LCL 地形雨与背风雨影、Budyko–Fu 陆面蒸散与全球水热闭合，并沿地形汇流生成河段与湖泊。
- **高档**保留立方球 C2 流体精算，供离线高拟真气候对照与站点精算导出使用。

### 专业制图界面与探索工具

- 提供浅色／深色双主题、自适应主题的 Equal Earth 制图加载动画、Imhof 风格山体阴影、低饱和度制图色系、0 °C 冰冻线与高原等高线、全球经纬网、跨 2D / 3D 视图同步的海岸线／河流独立开关，以及默认开启、可在「要素」或「关于」中一键隐藏的右下角制图署名角标。
- 顶栏支持 **16 项可多选半透明叠加层**与不透明度调节，涵盖 15 类 Peel (2007) 柯本气候带、9 类 Whittaker–Ricklefs 潜在自然植被带，以及气温、降水、冰雪覆盖、干燥度、相对湿度、水分平衡、陆地产流、地形雨、季风反转、气压异常、风暴轴、海温异常（暖／寒流）、海面高度与地形坡度。
- 支持 **1–12 月季节滑块与自动播放**、表层风／高空急流／表层洋流矢量流场、右侧**实时悬停检视栏**，以及左侧「全球逐月汇流（m³/s）」月度水量对照。

### 人文地理、文明疆域与按需城图（M1–M6 / M3b）

- **宜居度、聚落与多式联运（M1–M3a）**：依据地形与气候计算宜居度场、陆路行走代价与山脉关隘，生成分级聚落（大都市 / 区域中心 / 城镇）、引力客流陆路网，以及通航内河、港口与球面海运航道。
- **国家疆域、生态文化圈与双语地名（M4–M5）**：生成自然地理州、气候约束生态文化圈、主权政权疆界与边疆带，并按文化音系确定性生成中/拉丁双语国家、聚落、山脉、大河与海域地名（防碰撞制图注记）。
- **矿藏与跨国资源商路（M3b）**：将 13 类自然/幻想矿藏接入聚落归属、矿业支线与跨国战略商路咽喉节点。
- **按需局部地形城图（M6）**：点击任意聚落即可按真实周边高程与水岸实时生成城墙、驳岸、道路、公园、建筑街区与实名坊区，支持一键导出高清 PNG（可直接用于 Foundry VTT / Roll20）与矢量 SVG。

### 作者工作流、双语界面与多格式导出

- **交互式球面地形塑形、轮廓导入与制图注记**：支持在 2D 地图与 3D 球体上直接用笔刷造陆、压低海域、刻画山脊、整平高原或平滑地势（`src/ui/terrain_sculpt.rs`），支持导入 PNG / JPEG 等距圆柱黑白轮廓图或灰度高度图并注入真值层重算完整气候、水系与人文疆界，以及支持政权／聚落／山河原地改名与贝塞尔曲线地图嵌字（`src/ui/cartography.rs`）。
- 支持显式重建、生成中随时取消与原子发布（旧有效世界保留到新产物发布完成，不发布过时或半成品状态），以及**简体中文 / English 双语界面一键切换**（首次启动自动识别系统语言并持久化记忆）。
- 支持标准桌面生产力快捷键与逐层焦点控制：`Ctrl+N` 新建、`Ctrl+O` 打开、`Ctrl+S` 保存、`Ctrl+Shift+S` 另存为（原生桌面系统文件对话框读写 `.sekai.json` 配方）、`Ctrl+Z` / `Ctrl+Y`（`Ctrl+Shift+Z`）撤销与重做、`Ctrl+K` 地名与名录搜索、塑形模式 `[` / `]` 缩放笔刷半径、`Esc` 逐层退出当前浮窗或交互态；若显卡环境初始化失败会弹出可见的系统排查提示。
- **主地图顶栏「导出地图 / Export」**支持原生保存框与一键打开导出文件夹：
  - **高清成图 PNG**：全图 `3072 px` / 当前视野 `2400 px` 高清栅格成图（含细床浮雕山影、活跃叠加层、河网、国界、道路与聚落）；
  - **印刷级矢量 SVG**：全图与当前视野 `2048 px` 分层矢量 SVG（含 M5 防碰撞地名与图名框）；
  - **3D 引擎 16-bit 高度图包**：Equirectangular `2048×1024` 真 16-bit 灰度高度图 PNG + 8-bit 海洋/湖泊/干陆水体遮罩 PNG + 高程标定 JSON（面向 Blender / Unreal / Unity / WorldPainter）。
- 「站点气候」支持选点或推荐锚点，预览采样足迹、气候生态摘要与 12 个月气象/蒸散辐射/沿海海洋表，并导出带产物指纹的 V4 单站点或空间网格 JSON。

## 当前边界与未包含范围

- 全球物理在已声明的真值层求解与发布，更细水岸由当前床面与连通规则派生；窄于支持尺度的海峡、小岛与小湖仍受支持尺度限制并标为未解析细节。湖泊初始库存与湖面取初始地形，月度汇流按 Priestley–Taylor 扣除湖面蒸发并计入水量账本；暂不含地下水与双向地表演化。
- Sekai 定位为**物理自洽的程序化世界与制图集创作工具**（交互式地形笔刷与导入轮廓均注入权威真值层并重算下游气候、水文与人文因果），当前不包含脱离物理因果的手绘涂改国界、历史编年史动态推演、实时第一人称 3D 游戏引擎或预测级气象模拟器。
- 算法与界面的最终交付以用户实际使用与视觉验收为准；免费开源 Steam 打包与上架说明见 [`docs/STEAM_RELEASE_GUIDE.md`](docs/STEAM_RELEASE_GUIDE.md)。

## 本地运行与构建

### 原生桌面版

可从仓库 [Releases](https://github.com/skopunarverk/sekai/releases) 下载 Nightly 自动构建产物，或在仓库根目录运行：

```powershell
cargo run --release --bin sekai
```

推荐体验与验收步骤：

1. 使用默认 Civ Atlas 来源、草稿档或标准档（如种子 `42`），点击重建或调整地形形状参数后重新生成，确认完整原子发布。
2. 切换 Equal Earth / 等距圆柱 / 3D 球体，开启 Imhof 山体阴影、等值线、经纬网与多项半透明叠加层（如柯本气候、植被带、海温异常），拖动 1–12 月滑块并移动鼠标查看右侧实时悬停检视栏及左侧「全球逐月汇流（m³/s）」。
3. 放大海岸、河口与湖泊观察 LOD 细节与点选读数；在生成途中点击取消，确认不会丢失此前有效地图。
4. 桌面端修改参数后测试撤销／重做，并通过「文件」菜单保存与重新打开 `.sekai.json` 配方；如遇版本兼容提示，确认后升级为新副本。
5. 展开「站点气候」，使用选点或推荐锚点查看足迹与月表，并导出 JSON（原生通过系统保存框默认写入 `Documents/Sekai/site-climatology/`，网页版复制到剪贴板）。

### Web 本地构建

本地快速单线程回退预览（不启用多线程 `+atomics`）可在安装工具链后运行：

```powershell
rustup target add wasm32-unknown-unknown
cargo install --locked trunk
trunk serve --release
```

线上 GitHub Pages 部署的多线程 Web Workers + Rayon 产物由 [`.github/workflows/pages.yml`](.github/workflows/pages.yml) 使用 nightly 工具链、`-Z build-std=std,panic_abort` 与 `wasm32` `+atomics` 特性自动构建并发布至 `gh-pages` 分支。

### 安卓平板 APK 构建

面向 64 位安卓平板（Android 10+ / API 29+，`arm64-v8a`），需要 Vulkan 1.1 或更高版本，支持横屏全屏、双指缩放和平移。安装 Android SDK（包含支持 16 KB 页对齐的构建工具和平台）、NDK r27+ 与 JDK 17+，在当前终端通过环境变量 `SEKAI_ANDROID_KEYSTORE_PASS` 提供签名口令，再在仓库根目录运行以下命令。

```powershell
rustup target add aarch64-linux-android
powershell -ExecutionPolicy Bypass -File packaging/android/build-apk.ps1
# Linux / macOS:
# bash packaging/android/build-apk.sh
```

产物默认输出至 `dist/android/sekai-<version>-android-tablet.apk`，可用 `adb install -r` 加上 APK 路径安装。配方与导出地图保存在应用专属目录 `Android/data/io.github.skopunarverk.sekai/files/Sekai/` 下，外部目录不可用时回退到内部目录。

本机构建默认复用 `target/android-apk/debug.keystore`，首次构建时生成。覆盖升级需要同一证书，请在清理构建目录前妥善备份密钥。也可以设置 `SEKAI_ANDROID_KEYSTORE` 与 `SEKAI_ANDROID_KEY_ALIAS` 指定已有密钥。GitHub Actions 每次使用临时签名，无法覆盖使用其他密钥安装的版本。

## 工程验证与文档

工程门禁包括 `cargo fmt --all -- --check`、严格 workspace Clippy（`--all-targets --all-features -- -D warnings`）与 `wasm32` 库检查；测试按改动影响面选择执行，高成本语料与参考探针默认保持 ignored/offline 运行。

| 分类 | 文档 |
| --- | --- |
| 协作与发布 | [唯一协作规则](AGENTS.md) · [Steam 免费开源上架指南](docs/STEAM_RELEASE_GUIDE.md) · [项目进度与研究收口](docs/PROGRESS.md) |
| 设计规格 | [界面与人机交互规范](docs/superpowers/specs/2026-12-18-sekai-ui-and-hci-conventions-design.md) · [地形雕塑与轮廓导入](docs/superpowers/specs/2026-12-14-world-authoring-sculpt-design.md) · [快速诊断气候](docs/superpowers/specs/2026-11-30-atlas-diagnostic-climate-design.md) · [单层真值与纯呈现 LOD](docs/superpowers/specs/2026-11-03-world-truth-scope-design.md) · [Civ Atlas 接入](docs/superpowers/specs/2026-11-01-civ-atlas-terrain-adoption-design.md) · [站点气候导出](docs/superpowers/specs/2026-10-26-site-climatology-export-design.md) · [作者配方闭环](docs/superpowers/specs/2026-09-30-phase-a-authoring-loop-design.md) |
| 兼容与实测 | [配方版本与来源兼容](docs/atlas-recipe-compatibility.md) · [海岸连通修复实测](docs/superpowers/measurements/2026-11-18-connected-atlas-coast.md) · [水体效率实测](docs/superpowers/measurements/2026-11-18-atlas-water-efficiency.md) · [C2 气候建议实测](docs/superpowers/measurements/2026-11-18-c2-climate-advisories.md) · [整合验证记录](docs/superpowers/plans/2026-11-01-integration-validation.md) |

## 作品墙与推荐署名

你使用 Sekai 生成的地图画面与气候／矿藏数据，可以自由用于小说、跑团、世界观设定集、视频演示与独立游戏创作（无额外强制限制条款）。

如果你愿意支持项目，欢迎在作品说明或画面角落保留一句推荐署名，或在开启「要素 → 制图角标（Sekai 署名）」的状态下截屏分享（专业排版需要时可随时一键隐藏）：

```text
Map generated with Sekai (github.com/skopunarverk/sekai)
```

欢迎浏览 **[Sekai 作品墙（docs/SHOWCASE.md）](docs/SHOWCASE.md)** 查看实机演示世界与社区作品，也欢迎通过 **[一键投稿表单](https://github.com/skopunarverk/sekai/issues/new?template=showcase.yml)** 提交你用 Sekai 创作的世界、跑团地图或独立游戏，我们会整理收录展示。

## 开源许可与致谢

- **开源许可**：本项目链接了 `crates/civ-atlas-terrain`（直接移植自开源项目 `guaner-334/civ-atlas` 的提交 `176cc9168a69be30d1e09bfd85db84a5f3fb99da`，采用 `AGPL-3.0-only`），因此结合它的 Sekai 产品整体按 **`AGPL-3.0-only`** 开源发布（完整许可证见 [LICENSE-AGPL-3.0](LICENSE-AGPL-3.0)）。
- **局部城图算法致谢（TownGeneratorOS）**：Sekai 的 M6 按需局部城图布局（`src/generators/human/city_plan_layout.rs`、`src/generators/human/city_plan.rs`）借鉴并致谢 **Oleg Dolya (Watabou)** 的开源项目 **[TownGeneratorOS](https://github.com/watabou/TownGeneratorOS)**（*Medieval Fantasy City Generator*，`GPL-3.0`），以 Rust 围绕 Sekai 自身的地形、海岸线、河道与宏观路网边界条件适配了其街区、街巷与城墙拓扑设计思路（共享顶点平滑、功能坊区划分、内巷切分与复合建筑融合等）；完整出处映射见设计规格 [docs/superpowers/specs/2026-12-05-m6-local-city-plan-design.md](docs/superpowers/specs/2026-12-05-m6-local-city-plan-design.md)。
- **上游出处与第三方许可**：完整上游声明、文件映射与第三方几何依赖许可见 [NOTICE-ATLAS.md](NOTICE-ATLAS.md) 与 [crates/civ-atlas-terrain/NOTICE.md](crates/civ-atlas-terrain/NOTICE.md)。
