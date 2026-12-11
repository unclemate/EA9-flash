# 镜头表焦距/光圈自定义 实现计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让镜头表的焦距（focal_mm）与光圈（select_av）真正写进固件镜像，cfg 表按生效焦距做键。

**Architecture:** 沿用 sidecar 重放模型：编辑存 sidecar（`user_focal_mm`/`user_select_av`），刷写/写参数时在 `locate()` 得到的偏移处就地 patch u16。固件（2.8.0）按镜像条目的 focal_mm 查 cfg 表、按 select_av 选槽，故主机侧 cfg 键改用生效焦距，AV 全表唯一。

**Tech Stack:** Rust（core/cli/gui 工作区），serde JSON sidecar，现有测试在 `core/tests/`。

**Spec:** `docs/superpowers/specs/2026-12-11-lens-focal-edit-design.md`

## Global Constraints

- 焦距范围 10..=1000 mm，允许重复；超出拒绝。
- AV 全表唯一（生效值含出厂默认）；禁止 EM_HW_SWITCH_AV = 0x10AA；禁止 AV < 4096。
- f 数 → AV：`n = round(6*log2(F))`，`av = 4096 + (256*n)/3`（截断）。
- 先 `locate()` 后 patch（顺序不得颠倒）。
- sidecar schema 保持 2，新字段 `#[serde(default)]`。
- 所有错误必须返回/显示（fail loud），不静默跳过。
- 仓库根无 Cargo.toml；构建在 `ea9up/` 下：`cargo test -p ea9up-core` 等。

## Review Focus

- 自定义焦距刷入后重新连接设备：`locate()` 在未打补丁的镜像文件上执行（sidecar 绑定原始镜像 hash），必须仍能定位——两条刷写路径（cli `patch_image`、gui `flash`）都是先 locate 后 apply，改补丁时不得打乱顺序。
- 生效焦距与出厂焦距不一致时，GUI 空白单元格回填和设备值比对必须按生效焦距匹配，否则一次无关的出瞳距编辑会清掉已存的名称表。
- sidecar 中 `user_select_av` 与另一槽的出厂 AV 冲突（跨默认/自定义查重）——保存与 apply 前都必须拒绝。
- 旧版 sidecar（无新字段）加载不得失败。
- patch 后镜像字节数不变（就地写 u16，`assert_eq!` 长度）。

---

### Task 1: core — patch 函数与 AV 工具

**Files:**
- Modify: `ea9up/core/src/lens_table.rs`
- Test: `ea9up/core/tests/lens_table.rs`

**Interfaces:**
- Produces:
  - `pub const HW_SWITCH_AV: u16 = 0x10AA;`
  - `pub fn av_from_f_number(f: f64) -> u16`（`4096 + (256*round(6*log2 f))/3` 截断；f <= 0 返回 0）
  - `pub fn patch_focal(app: &mut [u8], off: usize, idx: usize, focal_mm: u16) -> Result<()>`（offset +2，就地 u16）
  - `pub fn patch_select_av(app: &mut [u8], off: usize, idx: usize, av: u16) -> Result<()>`（offset +0，就地 u16）
  - 两者都校验 `idx < 27`、`focal_mm` 10..=1000 / `av >= 4096 && av != HW_SWITCH_AV`

- [ ] **Step 1: 写失败测试**（追加到 `core/tests/lens_table.rs`，复用现有的表构造 helper——见该文件现有的 `locate` 测试如何构造 27 条目镜像）

```rust
#[test]
fn patch_focal_and_select_av_write_in_place() {
    // build_table() = 该文件现有测试构造 27 条目镜像的方式；没有独立 helper
    // 就按现有测试的字面构造提取一个本地 fn。
    let mut app = build_table();
    let off = lens_table::locate(&app).unwrap();
    lens_table::patch_focal(&mut app, off, 3, 55).unwrap();
    lens_table::patch_select_av(&mut app, off, 3, 4096 + 256).unwrap();
    assert_eq!(app.len(), build_table().len());
    let e = off + 3 * lens_table::ENTRY_LEN;
    assert_eq!(u16::from_le_bytes(app[e + 2..e + 4].try_into().unwrap()), 55);
    assert_eq!(u16::from_le_bytes(app[e..e + 2].try_into().unwrap()), 4096 + 256);
}

#[test]
fn patch_validates_ranges() {
    let mut app = build_table();
    let off = lens_table::locate(&app).unwrap();
    assert!(lens_table::patch_focal(&mut app, off, 0, 9).is_err());
    assert!(lens_table::patch_focal(&mut app, off, 0, 1001).is_err());
    assert!(lens_table::patch_focal(&mut app, off, 27, 50).is_err());
    assert!(lens_table::patch_select_av(&mut app, off, 0, 4095).is_err());
    assert!(lens_table::patch_select_av(&mut app, off, 0, lens_table::HW_SWITCH_AV).is_err());
}

#[test]
fn av_from_f_number_matches_select_av_grid() {
    for f in lens_table::FOCALS {
        assert_eq!(lens_table::av_from_f_number(f as f64 / 10.0), lens_table::select_av(f));
    }
    // STOP_OVERRIDES 的档位也能复现：15mm → f/1.6
    assert_eq!(lens_table::av_from_f_number(1.6), lens_table::select_av(15));
    assert_eq!(lens_table::av_from_f_number(0.0), 0);
}
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cd ea9up && cargo test -p ea9up-core --test lens_table`
Expected: FAIL（函数不存在）

- [ ] **Step 3: 实现**（`lens_table.rs`；三个函数体直白，无需进一步说明。`patch_focal`/`patch_select_av` 照 `patch_name` 的 idx 校验 + 就地写模式）

- [ ] **Step 4: 跑测试确认通过**

Run: `cd ea9up && cargo test -p ea9up-core --test lens_table`
Expected: PASS（含既有测试）

- [ ] **Step 5: Commit** `git add ea9up/core && git commit -m "feat(core): in-place focal/select_av patchers and f-number->AV conversion"`

---

### Task 2: core — sidecar 携带并重放焦距/光圈，AV 唯一性校验

**Files:**
- Modify: `ea9up/core/src/sidecar.rs`
- Test: `ea9up/core/tests/sidecar.rs`

**Interfaces:**
- Consumes: Task 1 的 `patch_focal` / `patch_select_av`
- Produces:
  - `SidecarEntry.user_select_av: Option<u16>`（`#[serde(default)]`）
  - `pub fn effective_focal(e: &SidecarEntry, idx: usize) -> u16`（`e.user_focal_mm.unwrap_or(FOCALS[idx])`）
  - `pub fn validate(&self) -> Result<()>`：对 27 个生效 AV（`e.user_select_av.unwrap_or(select_av(FOCALS[i]))`）查重 + 拒绝 `HW_SWITCH_AV` 与 `< 4096`
  - `Sidecar::apply` 同时重放 `user_focal_mm` 与 `user_select_av`；返回值语义不变（应用条目数）
  - `pub fn applied_counts(&self) -> (usize, usize, usize)`（名称/焦距/光圈 各自非默认的条目数，供 CLI/GUI 汇报）

- [ ] **Step 1: 写失败测试**（追加到 `core/tests/sidecar.rs`，复用该文件现有的 sidecar 构造方式）

```rust
#[test]
fn apply_replays_focal_and_select_av() {
    // 构造：现有测试的 build_sidecar/镜像 helper + 第 3 条 user_focal_mm=Some(55),
    // user_select_av=Some(4096+256)
    let mut app = build_table_image();
    let off = lens_table::locate(&app).unwrap();
    let sc = build_sidecar_with(|e3| { e3.user_focal_mm = Some(55); e3.user_select_av = Some(4096 + 256); });
    assert!(sc.can_apply(&HASH, &app));
    sc.validate().unwrap();
    let n = sc.apply(&mut app, off).unwrap();
    assert_eq!(n, 27);
    let e = off + 3 * lens_table::ENTRY_LEN;
    assert_eq!(u16::from_le_bytes(app[e + 2..e + 4].try_into().unwrap()), 55);
    assert_eq!(u16::from_le_bytes(app[e..e + 2].try_into().unwrap()), 4096 + 256);
}

#[test]
fn validate_rejects_duplicate_and_reserved_av() {
    let sc = build_sidecar_with(|e3| e3.user_select_av = Some(5)); // 与槽 0 的出厂 AV 不同但 <4096
    assert!(sc.validate().is_err());
    let dup = build_sidecar_with(|e3| e3.user_select_av = Some(lens_table::select_av(FOCALS[0])));
    assert!(dup.validate().is_err()); // 与槽 0 出厂值重复
    let dup2 = build_sidecar_with(|e3| {
        e3.user_select_av = Some(4200);
        // 让槽 4 也 = 4200 需要两个条目都改 —— 构造函数若只支持单条目,
        // 直接手改 sc.entries[4].user_select_av
    });
    // 上面 dup2 的断言在构造后手改第二条实现,见测试文件内的实际写法
    assert!(dup2.validate().is_err());
}

#[test]
fn old_sidecar_without_new_fields_loads() {
    // 反序列化一段没有 user_select_av 字段的 JSON,字段为 None,validate 通过
}
```

（测试文件内的构造 helper 按该文件现有模式落地；`build_sidecar_with` 指对第 3 条目的定制。）

- [ ] **Step 2: 跑测试确认失败**

Run: `cd ea9up && cargo test -p ea9up-core --test sidecar`
Expected: FAIL（字段/方法不存在）

- [ ] **Step 3: 实现**（`sidecar.rs`：加字段、`validate`、`apply` 里加两行 patch 调用、`effective_focal`/`applied_counts`）

- [ ] **Step 4: 跑测试确认通过**

Run: `cd ea9up && cargo test -p ea9up-core`
Expected: PASS

- [ ] **Step 5: Commit** `git add ea9up/core && git commit -m "feat(core): sidecar replays user focal/select_av, unique-AV validation"`

---

### Task 3: core — cfg 编码放宽焦距键

**Files:**
- Modify: `ea9up/core/src/cfg.rs`（`encode_names` ~:148、`encode_scales` ~:207、出瞳距 journal 编码 ~:282-299）
- Test: `ea9up/core/tests/cfg.rs`

**Interfaces:**
- Produces: `encode_names`/`encode_scales`/出瞳距编码接受任意 `focal >= 1`（不再要求 ∈ FOCALS）；其余签名不变

- [ ] **Step 1: 写失败测试**（追加 `core/tests/cfg.rs`）

```rust
#[test]
fn encode_accepts_custom_focals() {
    let rows = ea9up_core::cfg::encode_names(&[(55, "custom".into())]).unwrap();
    assert!(!rows.is_empty());
    let row = ea9up_core::cfg::encode_scales(&[(55, 12)]).unwrap();
    assert_eq!(ea9up_core::cfg::decode_scales(&row_region(row)), [(55, 12)]);
    assert!(ea9up_core::cfg::encode_names(&[(0, "x".into())]).is_err());
    assert!(ea9up_core::cfg::encode_scales(&[(0, 1)]).is_err());
}
```

（`row_region` 按该测试文件现有的 row→region 辅助方式；若没有就把 row 包进一个 REGION 大小的 0xFF 数组再调用 decode——照现有测试的字面写法。）

- [ ] **Step 2: 跑测试确认失败**

Run: `cd ea9up && cargo test -p ea9up-core --test cfg`
Expected: FAIL（55 被拒）

- [ ] **Step 3: 实现**：三处 `!FOCALS.contains(...)` 改为 `focal == &0` / `focal == 0` 拒绝

- [ ] **Step 4: 跑测试确认通过**

Run: `cd ea9up && cargo test -p ea9up-core`
Expected: PASS

- [ ] **Step 5: Commit** `git add ea9up/core && git commit -m "feat(core): cfg encoders accept custom focal keys (nonzero)"`

---

### Task 4: cli — names 命令支持 --focal/--stop

**Files:**
- Modify: `ea9up/cli/src/main.rs`（`cmd_names` ~:464-511、`patch_image` 汇报 ~:113）

**Interfaces:**
- Consumes: Task 2 的 `validate` / `applied_counts`；Task 1 的换算
- Produces: `names <image> [--set idx=name] [--focal idx=mm] [--stop idx=F]`；patch_image 汇报改为按 applied_counts 打印三类计数

- [ ] **Step 1: 实现**：`cmd_names` 解析循环里加两个分支（模式照 `--set`：`split_once('=')`，idx 越界拒绝；`--focal` 解析 u16 后直接存 `user_focal_mm`（None 当值==FOCALS[idx]），`--stop` 解析 f64 → `av_from_f_number` → 存 `user_select_av`（None 当与出厂 AV 相同））。保存前调 `sc.validate()`，错误透传。更新 usage 文本（~:40）。`patch_image` 的 `println!` 改为用 `applied_counts` 打印，例如 `re-applied names/focals/stops: {n}/{f}/{s}`。
- [ ] **Step 2: 构建并手工验证**

Run: `cd ea9up && cargo build -p ea9up-cli`
然后对一个测试镜像（`core/tests` 的构造不可复用；用仓库中现有 release 镜像或临时构造——若都没有，跳过实物验证，靠 Task 2 的测试覆盖）：
`ea9up/target/debug/ea9up-cli names <img> --focal 3=55 --stop 3=4.0 && cat <img 所在目录>/ea9up.json`
Expected: JSON 里 entries[3].user_focal_mm=55、user_select_av=4228（4096+256/3*12=4228? —— 以 `av_from_f_number(4.0)` 实际输出为准，测试已断言与 `select_av` 同式）；重复 AV 时命令报错退出。

- [ ] **Step 3: 全量测试**

Run: `cd ea9up && cargo test --workspace`
Expected: PASS

- [ ] **Step 4: Commit** `git add ea9up/cli && git commit -m "feat(cli): names edits focal and dial stop; patch report counts"`

---

### Task 5: gui — 档位/焦距列生效，cfg 键改生效焦距

**Files:**
- Modify: `ea9up/gui/src/ui.rs`（`RowEdit` ~:52、`load_sidecar` ~:887、`save_sidecar` ~:913、`collect_changes` ~:943-1003、表格绘制 ~:800-860、locales）
- Modify: `ea9up/gui/locales/zh.yml`、`en.yml`

**Interfaces:**
- Consumes: Task 2 的 `effective_focal` / `validate` / `applied_counts`
- Produces:
  - `RowEdit` 新增 `stop: String`（f 数文本）；`STOPS[i]` 仍是出厂标签，用于 seed
  - `save_sidecar`：填 `user_select_av`（stop 解析 f64 → `av_from_f_number`；与出厂相同或解析空 → None）、`user_focal_mm`（同现有）；保存前 `sc.validate()`，错误进 `last_error`
  - `collect_changes`：键一律 `effective_focal`；**删除** ui.rs:984-989 的 focal mismatch 拒绝；名称/缩放的设备比对与空白回填按生效焦距
  - 档位列（ui.rs:812 现为只读 Label）变为可编辑 TextEdit（显示 f 数，seed 为出厂 f 数标签去掉 "f/" 前缀的数字——照焦距列的 seed 模式）

- [ ] **Step 1: 实现 `save_sidecar` + `load_sidecar`**：load 时 `user_select_av` 换算回 f 数填入 `row.stop`（无则 seed 出厂数值：由 `lens_table::select_av(FOCALS[i])` 反推或直接用 STOPS[i] 去前缀——选后者，简单）。
- [ ] **Step 2: 实现 `collect_changes` 改造**：所有 `(FOCALS[i], ...)` 键改 `effective_focal(&entry_i, i)`；注意 entries 需先从 rows 构造一次复用（照 save_sidecar 的 map）。
- [ ] **Step 3: 表格绘制**：档位列 TextEdit 绑 `row.stop`；locale 加键：`stop_invalid: "档位需为 f 数（如 4.0 或 1.4）"` / `av_duplicate: "档位 %{stop} 与其他行重复"`（en.yml 对应英文）；错误在保存/写参数路径上经现有 `last_error`/`collect_changes` Err 通道显示。
- [ ] **Step 4: 构建与测试**

Run: `cd ea9up && cargo test --workspace && cargo build -p ea9up-gui`
Expected: PASS / 构建成功（GUI 现有 i18n 测试通过）

- [ ] **Step 5: Commit** `git add ea9up/gui && git commit -m "feat(gui): editable dial stop and focal; cfg keyed by effective focal"`
