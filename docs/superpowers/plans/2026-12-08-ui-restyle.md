# UI 重设计（深色工具专业风）Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 按 mockup A（深色工具专业风）重做 ea9up GUI 视觉层：自定义明暗主题、语义化状态色、卡片化 section。

**Architecture:** 单文件改动（`ea9up/gui/src/ui.rs`）。新增 `theme` 辅助函数生成深/浅两套 `Visuals` 与语义状态色；section 由 `ui.group` 换成 `egui::Frame` 卡片；字号/间距分级。业务逻辑不动。

**Tech Stack:** Rust / eframe-egui

**Spec:** docs/superpowers/specs/2026-12-08-ui-restyle-design.md

## Global Constraints

- 强调蓝 `#1f6feb`；深色底 `#161b22` / 卡片 `#1e2229` / 描边 `#30363d` / 正文 `#c9d1d9` / 弱化 `#8b949e`；浅色底 `#f4f6f8` / 卡片白 / 描边 `#e2e6ea` / 正文 `#333`
- 深色为启动默认；明暗切换按钮保留
- 不改业务逻辑、i18n key、字体子集；不新增依赖
- `cargo test -p ea9up-gui` 必须全绿

## Review Focus

- 暗色模式下状态/错误文字对比度（当前 `DARK_GREEN`/`DARK_RED` 在深底下不可读）→ Task 1 测试断言暗色状态色与暗底差异足够
- 锁定（烧写中）状态下主按钮与重扫描按钮的禁用视觉仍可辨识 → Task 2 人工检查（egui 自动处理，目测确认）
- 主题切换即时生效且不重置布局 → Task 2 手动运行确认
- 两套主题下进度条/选中态用强调蓝 → Task 2 目测
- i18n 与字体子集测试不受新文案影响 → 既有测试覆盖（不新增界面文案）

---

### Task 1: 主题函数与语义状态色

**Files:**
- Modify: `ea9up/gui/src/ui.rs`（顶部新增函数，`impl App::new` 使用）

**Interfaces:**
- Produces: `fn visuals(dark: bool) -> egui::Visuals`；常量 `ACCENT: egui::Color32`；`fn status_ok(dark: bool) -> egui::Color32`、`fn status_err(dark: bool) -> egui::Color32`

- [ ] **Step 1: 写失败测试**（ui.rs 既有 `#[cfg(test)] mod tests` 中新增）

```rust
#[test]
fn theme_status_colors_differ_from_background_in_both_modes() {
    let dark_bg = egui::Color32::from_hex("#161b22");
    for dark in [true, false] {
        assert_ne!(status_ok(dark), status_err(dark));
        assert_ne!(status_ok(dark), if dark { dark_bg } else { egui::Color32::WHITE });
        assert_ne!(status_err(dark), if dark { dark_bg } else { egui::Color32::WHITE });
    }
    assert_eq!(ACCENT, egui::Color32::from_hex("#1f6feb"));
}
```

- [ ] **Step 2: 运行确认失败**：`cargo test -p ea9up-gui theme_status` → 编译错误（函数不存在）
- [ ] **Step 3: 实现** `visuals(dark)`、`ACCENT`、`status_ok/status_err`（按 Global Constraints 色板；`Visuals` 从 `egui::Visuals::dark()/light()` 克隆后改 `panel_fill`、`window_fill`、`faint_bg_color`、selection、圆角）
- [ ] **Step 4: 运行确认通过**：`cargo test -p ea9up-gui`
- [ ] **Step 5: Commit** `feat(gui): custom dark-first theme with semantic status colors`

### Task 2: 应用主题与卡片化 section

**Files:**
- Modify: `ea9up/gui/src/ui.rs`（`new()` 启动默认深色；toggle 处改调 `visuals()`；`device_section/flash_section/params_section` 的 `ui.group` → `egui::Frame` 卡片 + 标题字号 11 + 内边距 12；错误标签用 `status_err`；连接状态用 `status_ok/status_err`；进度条/主按钮用 `ACCENT`；section 间距 16）

**Interfaces:**
- Consumes: Task 1 的 `visuals/ACCENT/status_ok/status_err`

- [ ] **Step 1: 改 `new()`**：`set_visuals(visuals(true))`（深色默认），`dark: true`
- [ ] **Step 2: 改 toggle**：`ctx.set_visuals(visuals(self.dark))`，删除原 if/else
- [ ] **Step 3: 替换全部硬编码状态色**（`DARK_GREEN`→`status_ok(self.dark)`，`DARK_RED`/`RED`→`status_err(self.dark)`）
- [ ] **Step 4: section 卡片化**：`ui.group(...)` → `egui::Frame::group(ui.style()).fill(card).stroke(...).rounding(8.0).inner_margin(12.0).show(ui, |ui| {...})`（深浅各自的 fill 取自 visuals 字段）；标题 `RichText::new(...).small().weak()`；烧写主按钮 `.fill(ACCENT)`；进度条 `egui::ProgressBar::new(...).fill(ACCENT)`（若该 API 不存在则用 `animate`/默认并保持强调色通过 fill_color 字段，以 egui 实际 API 为准）；section 间 `ui.add_space(16.0)`
- [ ] **Step 5: 运行全部测试** `cargo test -p ea9up-gui` → PASS
- [ ] **Step 6: cargo run 目测**：深色启动、切换浅色、两套下可读、进度蓝
- [ ] **Step 7: Commit** `feat(gui): card sections, accent color and dark-first restyle`

### Task 3: 分支收尾与 PR

- [ ] **Step 1: 把分支上已有的未提交改动单独提交**（先 `git status`/`git diff` 审阅，按内容写 conventional commit）
- [ ] **Step 2: push `ea9up` 并 `gh pr create` 到 `main`**（标题覆盖整条分支工作）
