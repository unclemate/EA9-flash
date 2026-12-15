# 镜头库集成 Breitkopf 出瞳距表 — 短设计

日期：2026-12-15 · 状态：待批准

## 意图

ea9up GUI 参数表（27 焦距行，名称/出瞳距/缩放）每行增加镜头型号下拉选择器；选中后自动填入镜头名称和出瞳距（Breitkopf 实测 mm 值 ×10），用户仍可手动覆盖。降低逐行手填出瞳距的门槛。

## 数据源

Christoph Breitkopf 两张实测表，全量（Nikon F 定焦/变焦/第三方、rangefinder、无反、中画幅、其他，约 200+ 支）：

- https://chr-breitkopf.de/photo/exit_pupil.html
- https://chr-breitkopf.de/photo/exit_pupil_nikon_af.html

取每支镜头的无穷远值（AF 表的 Infinity 列）。变焦镜头按焦距端拆成多条目（沿用原表 `@ focal` 写法，focal_mm 取该端）。

## 方案取舍

- **A. 静态 Rust 常量表（选定）**：一次性脚本抓表 → 生成 `lens_db.rs`（`LENSES: &[(name, focal_mm, xpd_mm)]`），编译进二进制。零解析、零新依赖、离线可用；更新数据即重跑脚本。
- B. `include_str!` + serde JSON：多一层解析依赖和错误处理，对静态数据的灵活性收益不足。
- C. 外部数据文件：违背单二进制交付，安装器复杂化。

## 设计

1. **数据生成**：`ea9up/core/src/lens_db.rs` 由脚本生成（脚本不进仓库构建流程，生成一次提交源文件）。条目：镜头名（≤64 字节，与 lens_table 名称上限一致）、标称焦距 mm、出瞳距 mm（f64→u16 时 `round(mm*10)`，需落在设备 200..=4095 内；越界条目丢弃并在生成脚本输出里报告）。
2. **GUI（ui.rs）**：参数表每行名称格旁加 ComboBox「从镜头库选择」，按行焦距过滤 `LENSES`，项显示 `名称 (mm×10)`；选中 → 写入该行 `name` 与 `xpd` 两个现有编辑格。不改变任何现有写入/清空/journal 回填逻辑——选择器只是预填。
3. **CLI**：不做。
4. **换算假设**：×10（0.1mm/单位）未经实机验证，属初始猜测；值可改，后续用已知镜头实测校准。

## 非目标

- 不改 CLI、固件、cfg 管线、journal 编码。
- 不做镜头库搜索/自定义镜头库文件。
- 不集成 Lensrentals 独有数据、不猜缺失值。

## 待实现者决定

- ComboBox 具体放置与窄卡片布局适配（照现有 ui.rs 深色风格）。
- 同焦距多镜头的排序（按名称即可）。
