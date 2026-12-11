# 镜头表焦距编辑（user_focal_mm 生效）— 设计

日期：2026-12-11 · 基线：固件 E-mount-impl-on-Techart-EA9 tag 2.8.0

## 意图

让镜头表的 4 个字段真正全部可自定义：焦距、名称、出瞳距、离焦缩放。
前三者中名称/出瞳距/离焦缩放已可用；焦距虽已存入 sidecar
（`user_focal_mm`），但从未写进固件镜像——本次让它生效。

## 现状

- GUI 表已有 4 列（focal/name/xpd/scale），`user_focal_mm` 已写入 sidecar。
- `sidecar.rs::apply()` 只重放名称。
- 固件（2.8.0）：拨盘按 select_av 选槽，focal_mm 喂给 AF 数学
  （`em_focal_mm10`、`auto_xpd(focal)`）→ 改 focal_mm 是真实行为变更，
  不动槽位绑定，语义正确。

## 补充（同日）：光圈值（select_av）也可编辑

用户决定：**光圈值（select_av）全表唯一；焦距允许重复**（前文的焦距唯一
校验作废）。

固件 `lens_cfg_request(av)`（lens_cfg.c:86）按拨盘 AV 精确匹配条目的
`select_av` 选槽——光圈即拨盘键。设计同焦距：sidecar 新增
`user_select_av: Option<u16>`（serde default，schema 不升版），apply 时
就地写 u16（offset +0）。校验：

- UI 输入用 f 数（如 4.5），按 `n = round(6*log2(F))`、
  `av = 4096 + (256*n)/3` 换算（与 lens_table.rs 同式）。
- 不得等于硬件开关保留 AV（EM_HW_SWITCH_AV = 0x10AA）。
- **全表唯一**：27 个生效 AV（含未自定义的出厂值）不得重复，重复报错。
- 与焦距相同：先 locate 后 patch。

## 连锁修正：cfg 表按生效焦距做键

固件按镜像条目的 focal_mm 查 cfg 表（cfg_name_get(lens_cfg.c:139)、
cfg_cal_get(lens_cal.c)、cfg_scale_get(emount.c:128)）。焦距可自定义后：

- GUI/CLI 写 cfg（名称、出瞳距、缩放）的键一律用**生效焦距**
  （user_focal_mm.unwrap_or(FOCALS[i])）。
- `collect_changes` 删除现存的 focal_mismatch 拒绝逻辑（ui.rs:984-989）。
- `cfg.rs` 的 `encode_names`/`encode_scales` 放宽 `FOCALS.contains`
  校验为 `focal != 0`（cfg.rs:148、:207）；出瞳距 journal 同理。
- GUI 表格的键 seed（空白单元格回填、与设备值比对）同样按生效焦距。

## 目标 / 非目标

- 目标：刷写/写参数时把用户焦距重放进镜像；焦距值全表唯一。
- 非目标：不改 select_av/拨盘绑定；不改固件源码；不改 cfg 出瞳距/缩放管线。

## 方案（唯一合理路径）

焦距必须写进镜像（固件拿它做 AF 计算，主机侧无法代替）；沿用 sidecar
重放模型（用户已同意）。备选"仅主机侧生效"被固件架构排除。

## 设计

1. `lens_table.rs`：新增 `patch_focal(app, off, idx, focal_mm)` —
   就地写 u16（offset +2），长度不变。校验 10..=1000mm。
2. `sidecar.rs::apply()`：名称之外，对 `user_focal_mm` 为 Some 的条目
   调用 `patch_focal`，计数一并返回/汇报。
3. 焦距允许重复（用户决定），仅范围校验 10..=1000mm；AV 唯一性见下节。
4. 顺序保证：先 `locate()` 再打补丁（焦距变更会破坏 locate 的精确匹配，
   现有刷写管线已先 locate，两条路径各确认一次）。
5. CLI `names` 命令支持 `--focal <idx>=<mm>` 与 `--stop <idx>=<F>`
   （f 数，写入 sidecar 的 `user_focal_mm` / `user_select_av`，
   过各自校验）。

## 留给实现者的

- apply 返回值/日志格式沿用现有 "re-applied {n} ..." 风格，区分名称/焦距数。
- 测试：patch_focal 就地写、唯一性校验拒绝重复、apply 同时重放两种字段。
