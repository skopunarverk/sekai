# Sekai Steam 免费开源上架指南（Free & Open-Source / AGPL-3.0）

本指南面向将 **Sekai** 以**免费开源软件（Free & Open-Source, GNU AGPL-3.0-only）**上架 Steam 的完整实操流程，涵盖许可合规、Steamworks 后台配置、自动云存档、SteamPipe 打包上传、双语商店页文案草稿与发售前检查清单。

---

## 1. 免费开源（AGPL-3.0）与 Steam 合规边界

Sekai 链接了 `crates/civ-atlas-terrain`（移植自 `guaner-334/civ-atlas`，`AGPL-3.0-only`），整包遵循 **GNU AGPL-3.0-only** 免费开源发布。按本指南完成构建、打包与核验，可对齐 AGPL-3.0-only 对应源码与第三方归属义务以及 Steam 平台分发要求（正式发布前请仍按你的发行主体核对最新法律与 Steamworks 平台条款）：

1. **零专有 SDK 链接（DRM-free）**：不链接闭源 `steam_api64.dll` / Steamworks SDK，避免闭源库与 AGPL-3.0 传染冲突；同时 Steam 客户端自动分发、更新、社区讨论区、Steam Overlay 与 **Steam Auto-Cloud** 全部可在 Steamworks 网页端零代码启用。
2. **精确对应源码与完整许可包（AGPL §6(d)）**：正式公开发布必须从**干净、已提交、已打 Tag（如 `v0.3.0`）并已公开推送至 GitHub** 的提交构建（`--locked` 锁定依赖），通过 `packaging/steam/package-steam.ps1`（或 `.sh`）打包时会自动校验工作区干净，并向每个平台 Depot 根目录写入：
   - `SOURCE-OFFER.txt`（自动填入当前版本号、完整 Git Commit SHA、工作区状态与精确对应的源码树/归档 URL）
   - `licenses/LICENSE-AGPL-3.0`、`LICENSE-MIT`、`LICENSE-APACHE`
   - `licenses/NOTICE-ATLAS.md` 与 `licenses/civ-atlas-terrain/**`
   - `licenses/LICENSE-plotbiomes`（MIT）
   - `licenses/fonts/OFL.txt` 与 `licenses/fonts/README.md`（Noto Sans SC / Cinzel / EB Garamond / Source Serif 4，SIL OFL 1.1）
   - `licenses/epaint-default-fonts/*`（`UFL.txt`、`Hack-Regular.txt`、`NotoEmoji-OFL.txt`、`emoji-icon-font-mit-license.txt`，对应 `eframe` 内嵌的 `epaint_default_fonts` 字体许可）
3. **导出文件不污染安装目录**：Sekai 原生文件对话框默认将配方、成图、城图、高度图和站点气候保存至用户的 `Documents/Sekai/`（Windows 通过 `SHGetKnownFolderPath(FOLDERID_Documents)` 兼容重定向文档目录），避免写入 `steamapps/common/Sekai/` 引起权限或卸载清理问题。
4. **应用配置目录兼容**：应用保持既有持久化 ID（`Sekai - World Generator`），老用户升级后不会丢失 `%APPDATA%/Sekai - World Generator/data/app.ron` 等界面偏好。

---

## 2. Steamworks 后台配置建议

### 2.1 应用类型与定位
- **类型（App Type）**：`Application / Software`（软件）
- **分类标签（Categories / Tags）**：
  - `Design & Illustration`（设计与插画）
  - `Utilities`（实用工具）
  - `Worldbuilding` / `Map Editor` / `Procedural Generation` / `Tabletop` / `Free to Play` / `Open Source`
- **定价（Pricing）**：**Free（免费）**，商店页显式注明开源协议 `GNU AGPL-3.0` 与 GitHub 源码仓库地址。
- **支持语言（Supported Languages）**：
  - 简体中文（Interface）
  - English（Interface）
  - 应用首次启动时会自动识别操作系统语言（中文系统进简体中文，其余系统进英文），并可在顶栏右上角一键切换 `中文 / EN` 且持久记忆。

### 2.2 启动项与运行库依赖（Launch Options & Redistributables）
- **Windows**：
  - Executable：`sekai.exe`（64-bit）
  - **必选运行库**：在 Steamworks 后台 **Installation → Redistributables** 中勾选 **Microsoft VC++ 2015–2022 Redistributable (x64)**（MSVC 构建产物动态链接 `VCRUNTIME140.dll` / `VCRUNTIME140_1.dll`，干净系统缺少时将无法启动）。
  - **图形后端**：需要支持 Vulkan 或 DirectX 12 的显卡与驱动。
- **Linux / SteamOS**：Executable `sekai`（64-bit；若缺少 `zenity`/`kdialog` 会自动降级到应用内无覆盖唯一路径保存）
- **macOS**：Executable `sekai`（Apple Silicon `aarch64-apple-darwin`；如需上架 macOS，请另外完成 Apple Developer 签名与公证，或在 Steamworks 暂仅勾选已验证的平台）

### 2.3 Steam Auto-Cloud（零代码云存档，强烈推荐）
无需集成 Steamworks SDK，直接在 Steamworks 后台 **Application → Steam Cloud → Auto-Cloud** 为每个平台分别添加对应规则即可同步 `.sekai.json` 世界配方：
- **Windows**：Root `WinMyDocuments`，Subdirectory `Sekai/projects`，Pattern `*.sekai.json`
- **macOS**：Root `MacDocuments`，Subdirectory `Sekai/projects`，Pattern `*.sekai.json`
- **Linux**：Root `LinuxHome`，Subdirectory `Documents/Sekai/projects`，Pattern `*.sekai.json`
- **Quota**：100 MB / 1000 files（单个配方仅几 KB，完全够用）

---

## 3. 打包与 SteamPipe 上传步骤

### 3.1 本地组装 Depot 内容
正式发布前请先确保所有改动已提交并推送到公开仓库，然后打上与 `Cargo.toml` 版本一致的 Tag（如 `v0.3.0`）。在干净工作区运行：
```powershell
.\packaging\steam\package-steam.ps1
```
在 Linux / macOS 上运行：
```bash
./packaging/steam/package-steam.sh linux
# 或 macOS:
./packaging/steam/package-steam.sh macos
```
本地开发预览（允许未提交改动，**不可用于公开上传**）可追加 `-AllowDirtyStaging`（PowerShell）或 `--allow-dirty`（Bash）。
产物会通过临时目录原子替换生成到 `dist/steam/content/<platform>/`。

### 3.2 配置 SteamPipe VDF（已加入 `.gitignore`，不提交私密 ID）
1. 复制模板为真实文件：
   - `packaging/steam/app_build.vdf.template` → `packaging/steam/app_build.vdf`
   - `packaging/steam/depot_build_windows.vdf.template` → `packaging/steam/depot_build_windows.vdf`
   - `packaging/steam/depot_build_linux.vdf.template` → `packaging/steam/depot_build_linux.vdf`
   - `packaging/steam/depot_build_macos.vdf.template` → `packaging/steam/depot_build_macos.vdf`
2. 替换文件中的 `REPLACE_WITH_APP_ID` 和各平台 `REPLACE_WITH_*_DEPOT_ID`，并在 `app_build.vdf` 的 `"Depots"` 块中仅启用已实际构建并组装好的平台 Depot（模板默认已注释掉未组装的 Linux/macOS 条目）。
3. 模板默认将 `"Preview"` 设为 `"1"`，先执行一次干跑校验文件清单与日志；确认无误后再改为 `"0"` 正式上传：
   ```powershell
   steamcmd +login <your_steam_builder_account> +run_app_build "$PWD\packaging\steam\app_build.vdf" +quit
   ```
4. 在 Steamworks 网页端 **SteamPipe → Builds** 将刚上传的 Build 设为 `default` 分支并发布。

---

## 4. Steam 商店页双语文案草稿（可直接复制使用）

### 英文版（English Store Copy）

**Short Description (≤ 300 chars):**
> Free, open-source spherical world & atlas generator for worldbuilders, tabletop RPG GMs, and indie devs. Generate physically grounded terrain, 12-month climates, ocean currents, civilizations, languages, and local city plans in seconds—exportable as HD PNG, vector SVG, and 16-bit heightmaps.

**About This Software:**
> **Sekai** is a free, open-source (AGPL-3.0) procedural fantasy world and atlas studio built in Rust with `wgpu`. Generate an entire coherent planet from a seed—or sculpt continents on the 2D map and 3D globe and import PNG/JPEG contour or heightmap masks—backed by a single verified spherical model with climate, hydrology, mineral geology, civilizations, procedural languages, and on-demand local city plans.
>
> **Key Features**
> - **2D Equal Earth & 3D Globe from One Source of Truth**: Switch seamlessly between Equal Earth, Equirectangular, and an interactive 3D globe with continuous coastline LOD refinement as you zoom in.
> - **Interactive Spherical Sculpting, Mask Import & Cartographic Lettering**: Sculpt land, sea straits, mountain ridges, and plateaus directly in 2D/3D, import PNG/JPEG contour or heightmap masks that trigger full climate/hydrology/civilization recalculation, rename entities in place, and draw curved map inscriptions—complete with Undo/Redo and desktop shortcuts (`Ctrl+N/O/S/Shift+S`, `Ctrl+Z/Y`, `Ctrl+K` place search, `[` / `]` brush radius, layered `Esc`).
> - **Fast Physical Climate & Hydrology**: Wind-driven ocean gyres (warm/cold currents), 12-month seasonal temperature/precipitation/snowpack, monsoon reversal, orographic rain shadows, Peel Köppen climate zones, Whittaker biomes, rivers, and lakes.
> - **Living Human Geography (M1–M6)**: Habitability & mountain passes, tiered settlements, overland roads, maritime & inland river trade lanes, sovereign polities & culture spheres, mineral deposits & strategic resource trade corridors, plus procedural bilingual place names.
> - **On-Demand Local City Plans**: Click any settlement to generate a terrain-adaptive medieval/fantasy city map with walls, waterfront quays, curved blocks, parks, landmarks, and named districts.
> - **Creator-Ready Exports**:
>   - **High-Res PNG (3072 px / 2400 px & City Plans)**: Ready for Foundry VTT, Roll20, and lore documents.
>   - **Layered Vector SVG**: Print-grade vector plates with crisp borders, rivers, roads, and collision-free labels.
>   - **16-bit Heightmap + Water Mask + Calibration JSON**: Direct import into Blender, Unreal Engine, Unity, or WorldPainter.
>   - **V4 Site Climatology JSON**: Monthly meteorology, radiation, and coastal ocean tables for game worlds.
> - **100% Free & Open Source**: No subscriptions, no DRM, no restrictions on commercial use of your generated maps. Full source code available on GitHub under GNU AGPL-3.0.
>
> *Note: Sekai is a worldbuilding & cartographic atlas studio (terrain sculpting and imported masks feed directly into spherical physical and human-geography recalculation) rather than a real-time 3D first-person game engine, predictive weather simulator, or freehand political-border paint program.*

### 中文版（简体中文商店文案）

**简短描述：**
> 免费开源的球面幻想世界与制图集生成器，面向世界观创作者、跑团主持人与独立游戏开发者。数秒生成同一物理底座下的球面地形、12 个月气候、大洋环流、文明疆域、文化地名与局部城图，支持一键导出高清 PNG、矢量 SVG 与 16-bit 引擎高度图。

**关于此软件：**
> **Sekai** 是一款基于 Rust 与 `wgpu` 打造的免费开源（AGPL-3.0）程序化幻想世界地图生成器。它以单一已验证的球面世界模型同时驱动 2D 等面积投影与 3D 球体，完整衔接自然地理、气候水文、矿藏商路、文明疆域、程序化地名与按需局部城图。
>
> **核心特色**
> - **2D / 3D 同源呈现与连续海岸细化**：在 Equal Earth 等面积投影、等距圆柱与 3D 球体间无缝切换，缩放时按真实地形床面连续细化海岸、岛链与河口。
> - **交互式球面地形塑形、轮廓导入与曲线嵌字**：支持在 2D 地图与 3D 球体上直接用笔刷造陆、开凿海峡、刻画山脊，或导入 PNG/JPEG 黑白轮廓与灰度高度图（注入真值层重算完整气候、水系与文明疆界），支持原地改名、贝塞尔曲线嵌字以及桌面生产力快捷键（`Ctrl+N/O/S/Shift+S`、`Ctrl+Z/Y` 撤销重做、`Ctrl+K` 地名搜索、`[` / `]` 调节笔刷半径、`Esc` 逐层退出）。
> - **物理驱动的 12 个月季节气候与水文**：涵盖 Stommel 暖/寒洋流、1–12 月季节动画、季风反转、地形雨与背风雨影、Peel 柯本气候、Whittaker 植被带与完整流域河网。
> - **从自然延伸到文明的人文地理**：宜居度与山脉关隘、分级聚落、陆/河/海多式联运航道、国家疆域与生态文化圈、矿藏分布与跨国资源商路，以及按文化音系生成的双语地名注记。
> - **按需生成局部地形城图**：点击任意聚落即可按真实周边地形与水岸实时推演城墙、驳岸、街区建筑、林地与实名坊区。
> - **开箱即用的多格式导出**：
>   - **高清成图 PNG（全图 3072 px / 区域 2400 px / 城图 1600 px）**：可直接导入 Foundry VTT、Roll20 或设定集排版。
>   - **印刷级矢量 SVG**：包含细床山影底图与全套矢量图层、防碰撞地名标注。
>   - **16-bit 灰度高度图 + 水体遮罩 + 标定 JSON**：面向 Blender / Unreal / Unity / WorldPainter 无损还原真实海拔。
>   - **V4 站点气候 JSON**：为独立游戏提供精确的 12 个月气象、辐射与沿海海洋表。
> - **永久免费、完全开源、产物自由商用**：无订阅、无 DRM，你用 Sekai 生成的地图、城图、高度图与数据可自由用于小说、跑团与商业游戏。
>
> *说明：Sekai 定位为物理自洽的世界观与制图集创作工具（交互式地形笔刷与导入轮廓均注入真值层重算气候、水文与文明因果），并非实时第一人称 3D 游戏引擎、预测级气象模拟器或脱离地理因果的手绘国界涂鸦软件。*

---

## 5. 上架素材与终检清单

### 5.1 商店美术与视频素材清单
- [ ] **Header Capsule**：`920 × 430 px`
- [ ] **Small Capsule**：`462 × 174 px`
- [ ] **Main Capsule**：`1232 × 706 px`
- [ ] **Vertical Capsule**：`748 × 896 px`
- [ ] **Library Hero / Logo / Capsule**：按 Steamworks 最新 Graphic Asset Templates 导出
- [ ] **至少 5 张 1920×1080 无压缩实机截图**（建议覆盖：① Equal Earth 全图山影+疆界+地名、② 3D 球体深色模式、③ 柯本气候/洋流叠加层、④ 矿藏与跨国资源商路、⑤ M6 局部城图窗口）
- [ ] **30–60 秒无声/轻音乐实机预告片**（展示：点击生成 → 2D/3D 旋转缩放 → 切换气候月份动画 → 叠加政权/商路 → 点开 M6 城图 → 一键导出 PNG/SVG）

### 5.2 发布前验证清单
- [ ] 在干净 Windows 机器（无 Rust 工具链，已安装 VC++ 2015–2022 Redistributable x64）上直接双击 `dist/steam/content/windows/sekai.exe` 验证启动、中/英切换、打开/保存 `.sekai.json` 原生对话框、全部导出与「打开文件夹」按钮。
- [ ] 在 1280×720 逻辑分辨率（如 1080p 150% DPI 笔记本）下检查顶栏、左侧参数栏与右侧检视栏无严重遮挡或裁剪。
- [ ] 核对 Depot 目录中存在已填充精确版本号与提交哈希的 `SOURCE-OFFER.txt`、完整 `licenses/*`（含 `licenses/fonts/*` 与 `licenses/epaint-default-fonts/*`）且该 Git Commit 已公开推送至远程仓库。
- [ ] 在 Steamworks 提交「Coming Soon（即将推出）」页面审核，公开攒愿望单满 14 天后正式发布。
