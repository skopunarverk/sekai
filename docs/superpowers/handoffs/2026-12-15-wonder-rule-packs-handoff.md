# 下一会话交接 · 世界观规则包

## 可直接复制的提示词

请在 Sekai 当前工作区实施世界观规则包的第一阶段。先读根目录 `AGENTS.md`、本文和
[设计修订](../specs/2026-12-15-world-setting-wonder-packs-design.md)，再核对当前源码与
未提交改动。保留已有工作，先写任务化计划，再直接实现、接入 UI 并验证。

用户已确认核心提供机制、世界观定义内容。以现有奇观志为首批消费者，复用
`src/rules/` 的规则包、能力解析与身份机制，让自然奇观、重大工程和同源星门
由可替换的数据定义驱动。用同一世界切换有无幻想内容，允许作者无需改 Rust 即可
创建一条改变选址条件的自定义奇观，并能查看依据、地图定位、试算、保存配方及重开。
证明切换和失败回退不会污染无关世界数据。按设计修订的验收场景执行，报告实测结果、
未通过项和用户 UI 复验步骤。暂不扩展到完整魔法模拟或永久贸易重算。

## 工作区与起点

- 记录时分支 `feature/atlas-wonders`，HEAD 为 `9250da0`。奇观志及其它功能有大量
  未提交和未跟踪文件。仅从 HEAD 新建干净工作区会丢失本阶段依赖，执行前核对
  `git status -sb` 和实际文件，避免覆盖、清理或混入别人的修改。
- [前一轮计划与实测](../plans/2026-12-14-atlas-wonders.md)记录了桌面操作、种子与门禁。
  当时全仓格式与 Clippy 被 `src/bin/export_vxatlas.rs` 既有问题阻挡，WASM 有
  `terrain_mask_import.rs` 未读字段警告。重新验证当前状态，不把历史结果当成现状。

| 入口 | 需要核对的边界 |
| --- | --- |
| `src/rules/{builtin,capability,manifest,registry,resolution}.rs` | 现有规则包注册、身份、能力合并与冲突检查 |
| `src/world/human/wonders.rs` | 当前 `Wonder`、`Link` 与 `Journey` 的运行时语义 |
| `src/generators/human/resource_trade/wonders.rs` | `WonderAtlas::new`、`gate_pairs` 和 `travel` |
| `src/generators/human/resource_trade.rs` | 与试算共享的联运图和最短路，保留原贸易结果 |
| `src/ui/wonders.rs`、`src/app.rs` | 具名内容、名录、窗口缓存、定位与实际 UI 回归测试 |
| `src/app/{authoring,project_file,project_ui,pipeline}.rs` | 作者输入、项目清理、保存兼容与生成器版本 |
| `src/world/natural/minerals.rs` | 矿种稳定 ID、目录与生成哈希。类别可影响星门资格，不能只看矿点生成哈希 |

本交接只描述已有入口。产品方向、建议范围和验收以设计修订为准。
