# Civ Atlas 地形结合产品许可说明

本构建实际链接 `crates/civ-atlas-terrain`，其中地形实现直接移植自
guaner-334/civ-atlas，固定提交
`176cc9168a69be30d1e09bfd85db84a5f3fb99da`。该实现采用 AGPL-3.0-only；
结合它的 Sekai 产品按 AGPL-3.0-only 提供，完整许可证见 `LICENSE-AGPL-3.0`。
这不改变原有独立代码和第三方组件的许可证或版权归属。

原 Sekai/eframe 模板的 `LICENSE-MIT` 和 `LICENSE-APACHE` 均保留。
移植出处、原作者及各几何依赖的 MIT/ISC 声明见
`crates/civ-atlas-terrain/NOTICE.md` 与该目录的 `licenses/`。
实际构建对应源码包括本仓库及该路径包；TypeScript 参照仅用于离线验证，
产品生成过程不依赖网页服务、JavaScript 或磁盘世界缓存。

本仓库（https://github.com/skopunarverk/sekai）公开发布上述对应源码，
GitHub Pages 在线预览（https://skopunarverk.github.io/sekai/）由本仓库主分支直接构建部署。

## 局部城图算法出处（TownGeneratorOS）

Sekai 的 M6 按需局部城图布局（`src/generators/human/city_plan_layout.rs`、
`src/generators/human/city_plan.rs`）借鉴并致谢 **Oleg Dolya (Watabou)** 的
开源项目 ***TownGeneratorOS***（*Medieval Fantasy City Generator*，
https://github.com/watabou/TownGeneratorOS ，采用 `GPL-3.0`）。
Sekai 以 Rust 围绕自身的地形、海岸线、河道与宏观路网边界条件适配了其
街区、街巷与城墙拓扑设计思路（共享顶点平滑、功能坊区划分、内巷切分与复合建筑融合，
完整映射见 `docs/superpowers/specs/2026-12-05-m6-local-city-plan-design.md`）。
Sekai 整体按 `AGPL-3.0-only` 发布（完整许可证见 `LICENSE-AGPL-3.0`）。
