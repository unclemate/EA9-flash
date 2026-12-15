# 镜头库集成 Breitkopf 出瞳距表 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** GUI 参数表每行加镜头型号下拉框，从内置 Breitkopf 镜头库预填名称与出瞳距（mm×10），可覆盖。

**Architecture:** 一次性 Python 脚本抓取 Breitkopf 两页表格 → 生成 `ea9up/core/src/lens_db.rs` 静态常量表（编译进二进制）。GUI 的名称列内加 egui ComboBox，按行焦距过滤，选中写现有 `RowEdit.name`/`RowEdit.xpd` 编辑格。

**Tech Stack:** Rust (egui/egui_extras), python3（仅数据生成，不进构建）。

**Spec:** docs/superpowers/specs/2026-12-15-lens-db-exit-pupil-design.md

## Global Constraints

- 设备出瞳距有效范围 `200..=4095`（cfg.rs 同款校验）；换算 `xpd = round(mm * 10)`。
- 镜头名 ≤ 63 字节（lens_table 名称 64 字节上限含结束余量）；超限条目丢弃并在脚本输出报告。
- 不改 CLI、固件、cfg 管线、journal 编码；不加运行时依赖。
- 仓库根无 Cargo.toml；构建命令 `cargo build/test`（在 ea9up/ 内）。
- 工作区有一个未提交的 3 行 ui.rs 修复（flash 状态复位），在功能分支上先单独提交为 `fix(gui): ...`，不与功能混合。

## Review Focus

- 换算 ×10 是未验证假设：ComboBox 只预填，绝不锁格；用户必须能随时改 name/xpd（测试：选择后手动改值不被回写覆盖）。
- 行焦距无效（user_focal 解析失败）时下拉不崩溃、不误填（测试：非数字焦距行为）。
- 名称超 63 字节的条目必须被生成器丢弃而非截断（测试：生成器输出断言）。
- 越出 200..4095 的 mm 值（如 19.0mm→190）必须丢弃并报告，不得进入表（测试：lens_db 单测）。
- 生成脚本对解析失败的行打印完整清单（fail loud，静默跳过禁止）。

---

### Task 1: 数据生成脚本 + lens_db.rs

**Files:**
- Create: `ea9up/scripts/gen_lens_db.py`
- Create: `ea9up/core/src/lens_db.rs`（生成产物）
- Modify: `ea9up/core/src/lib.rs`（注册 `pub mod lens_db;`）

**Interfaces:**
- Produces: `lens_db::LensEntry { pub name: &'static str, pub focal_mm: u16, pub xpd: u16 }`；`pub static LENSES: &[LensEntry]`（按 focal_mm 升序、同焦距按名称排序）。

- [ ] **Step 1: 写 `gen_lens_db.py`**

抓取 https://chr-breitkopf.de/photo/exit_pupil.html 与 https://chr-breitkopf.de/photo/exit_pupil_nikon_af.html，解析表格行。规则：
- AF 表取 Infinity 列；"no data"/"N/A"/"same" 行跳过（same 用主值）。
- 条目名带 `@ Xmm` 的变焦拆为多条，focal_mm = X；定焦从名称提取焦距：先 `(\d+)\s*mm`，再 `f=[\d.]+/(\d+)` 类斜杠式（如 `1.4/35`），解析失败的行收集进脚本内的 `MANUAL` 覆盖表（人工标注 focal_mm），仍失败则打印并中止（exit 1）。
- mm 值允许小数；`xpd = round(mm*10)`；`xpd` 越出 `200..=4095` 或名称 >63 字节 → 丢弃并打印。
- 输出 rust 源文件：`LensEntry` 结构体 + `LENSES` 静态数组 + 一个 `#[cfg(test)] mod tests`（非空、范围、字节长、排序不变量）。
- 结尾打印统计：总数、丢弃数及原因。

- [ ] **Step 2: 运行脚本生成 lens_db.rs，人工核对统计输出**

Run: `python3 ea9up/scripts/gen_lens_db.py > /dev/null && head -40 ea9up/core/src/lens_db.rs`
Expected: 脚本打印 N 支镜头、丢弃清单；`MANUAL` 表为空或已补全；生成文件含测试模块。

- [ ] **Step 3: 注册模块**

`lib.rs` 加 `pub mod lens_db;`。

- [ ] **Step 4: 跑测试**

Run: `cargo test -p ea9up-core lens_db`
Expected: PASS

- [ ] **Step 5: Commit**

```bash
git add ea9up/scripts/gen_lens_db.py ea9up/core/src/lens_db.rs ea9up/core/src/lib.rs
git commit -m "feat(core): embed Breitkopf exit-pupil lens database"
```

### Task 2: GUI 镜头选择下拉

**Files:**
- Modify: `ea9up/gui/src/ui.rs`（名称列，~1477-1483）
- Modify: `ea9up/gui/locales/zh.yml`、`en.yml`（新增 `xpd_pick` 提示文案，如 "从镜头库选择…" / "Pick from lens DB…"）

**Interfaces:**
- Consumes: `lens_db::LENSES`、`lens_db::LensEntry`（Task 1）；`RowEdit { name, xpd, .. }`（现有）。

- [ ] **Step 1: 名称列改为 horizontal(ComboBox + TextEdit)**

- ComboBox：`selected` 为 None 时显示 `t!("xpd_pick")`；过滤条件：`row.user_focal.trim().parse::<u16>()` 成功且等于 `entry.focal_mm`；解析失败则列表为空（显示禁用态，不崩溃）。
- 项文案：`format!("{} ({}mm)", e.name, e.xpd)`（xpd 即设备值，÷10 即 mm，直接显示设备值避免误导）。
- `on_selected`：`row.name = e.name.to_string(); row.xpd = e.xpd.to_string();`——仅预填两个现有格，不写任何其他状态。
- TextEdit 保持原样（`!locked`、desired_width 调小腾出下拉空间，数值自定）。
- locked 状态下整个 horizontal 禁用（沿用 `add_enabled` 模式）。

- [ ] **Step 2: 加 locale 键**（zh/en 两份，文案对照 en.yml 现有风格）

- [ ] **Step 3: 构建 + 全量测试**

Run: `cd ea9up && cargo build --release && cargo test`
Expected: PASS

- [ ] **Step 4: 手动验收（执行者有设备则做，无设备记录跳过）**

`cargo run -p ea9up-gui --release`：下拉过滤正确、选中预填两格、手动改值保留。

- [ ] **Step 5: Commit**

```bash
git add ea9up/gui/src/ui.rs ea9up/gui/locales/zh.yml ea9up/gui/locales/en.yml
git commit -m "feat(gui): lens-model picker prefills name and exit pupil from lens DB"
```

### Task 3: 分支、独立修复提交与 PR

**Files:** 无新改动。

- [ ] **Step 1: 建分支**

`git checkout -b lens-db-exit-pupil`（从当前 HEAD 0.3.0）。

- [ ] **Step 2: 单独提交既有 3 行修复**

```bash
git add ea9up/gui/src/ui.rs && git stash push --keep-index  # 若顺序有冲突则以实际状态为准，原则：该 3 行改动独立成一个 fix 提交
git commit -m "fix(gui): clear leftover flash status bar on successful cfg read"
```

注意：Task 1/2 的提交须在此之后（先建分支再写代码，则本任务 Step 1 前置于 Task 1——执行者按此顺序落提交即可）。

- [ ] **Step 3: push 并建 PR（base: main）**

```bash
git push -u origin lens-db-exit-pupil
gh pr create --base main --title "feat(gui): Breitkopf lens DB with exit-pupil picker" --body "<summary + test plan>"
```

PR body 含：两表来源链接、×10 换算未实机验证的说明、测试计划（cargo test、GUI 手动验收）。
