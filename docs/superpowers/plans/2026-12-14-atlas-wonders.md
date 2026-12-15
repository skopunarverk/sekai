# 奇观志交互试算实施计划

目标是让作者对同一条实际货运线路比较开放、停运和星门接通的结果。
使用 Rust、egui 与既有 M3b 快照，按[奇观志规格](../specs/2026-12-14-atlas-wonders-design.md)在当前会话执行。

## 全局约束和复核

只读派生、按需构建、零新依赖。复核等值排名、孤立城市、零成本环、换世界后旧索引、
地球背面和地图接缝。工作区有其他未提交开发，不能打包进本变更。

## 任务一 · 交通试算与分组

- [x] 用现有 `tests/m3b_resource_trade.rs` 记录基线与指纹，建立小图关闭、断开、
  零代价捷径测试。原贸易套件无法发现额外边改变替代路径的问题。
- [x] 在 `src/generators/human/resource_trade.rs` 提取共用图和最短路工作区，
  在其子模块 `wonders.rs` 以 `WonderAtlas` 选址并试算。在 `src/world/human/`
  定义实际交给 UI 的类型。运行窄单测与 M3b Release 对照。

## 任务二 · 接入 UI 与地图

- [x] `src/ui/wonders.rs` 绘制双语名录、端点、实际路径和代价，复用既有定位与城图。
  `src/app.rs` 连接快照与控件，窗口关闭时不计算。用当前世界试切换选项和焦点。
- [x] 验证格式、Clippy、桌面 Release、WASM 和既有工作区门禁，记录用户 UI 复验步骤。

## 执行记录

- 记录时基线为 `9250da0` 加工作区已有改动，分支 `feature/atlas-wonders`。本轮复用
  已有的地名跳转和城图动作，保留其他作者的工作。改动未提交。
- 交易图提取前后，在同机同输入的 `m3b_seed42` 对照中，完整贸易指纹逐字节一致。
  关闭单段、替代通路、断开、零代价边、同城去重和并列选择均用小夹具验证。
- 独立复核发现自然条目可能残留前一条路线，工程端点未使用道路的实际锚点，准星
  覆盖标记，以及项目重置可能保留旧矿层。已用实际城市和线路几何定位，改变绘制顺序，
  切换时重置路径与缓存。旧矿层问题在修复前复现，修复后测试通过。
- `cargo test --offline --release --lib --test m3b_resource_trade -- wonders_dialog_switches mineral_cosmetic_edits_survive_stage_cache wonders::tests m3b_seed42 --include-ignored`
  通过，含独立 egui 控件点击与路线绘制回归。没有扩大到多世界回归。
- 桌面 Release、库级严格 Clippy、WASM 库检查和 Trunk 打包通过。WASM 报已有
  `terrain_mask_import.rs` 未读字段。全仓格式及严格 Clippy 仍受本轮外
  `src/bin/export_vxatlas.rs` 的既有格式、参数数目和模式匹配问题阻挡。
- 复验：运行 `target/release/sekai.exe`，种子 42、草稿、均衡大陆、文明与国家、
  幻想矿藏，打开「奇观志」。本机灯塔航线停运由 204.8 变为 6772.5 km-eq，改选
  天穹之巅应撤掉方案线。选以太晶石，达西与佐斯查斯间由 14767.2 变为 0 km-eq。
  这些是本机观测，不是跨平台金样。桌面实际点验了灯塔线，星门与修正后的切换使用
  egui 自动操作验证。球体背面与接缝复用既有投影，尚待用户实机复验。
- 本次选择临时通行试算。关窗清除方案，不把停运或星门当成已采纳的世界改造。
  若需要长期保存和贸易重分配，须再定义作者输入、版本和货物流量验收。

## 每项承重技术的出处

地形见真值层与 Atlas 格字段，矿产选址、联运及转运见 M3b 和 Scheidel 2014 ORBIS，
非负权路径见 Dijkstra 1959，隐藏边见 NetworkX。幻想设定和测量证据见上引规格。
