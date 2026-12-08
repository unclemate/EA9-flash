# ea9up Rust Installer Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Cross-platform (Win/macOS/Linux) installer for the Techart LM-EA9: egui GUI + thin CLI that flashes firmware and reads/writes device parameters (lens preset & names, hardware version, exit-pupil journal) via the bootloader's HID protocol — never touching the bootloader itself.

**Architecture:** Cargo workspace with three crates: `ea9up-core` (all logic: protocol transport trait + hidapi impl, cfg record codec, lens-table locate/patch, pseudo-image composer, write pipeline, sidecar), `ea9up-cli`, `ea9up-gui` (thin fronts over the core). All logic is unit-tested against a mock transport / byte buffers; only the HID transport and a final hardware pass are untested by construction.

**Tech Stack:** Rust (stable), `hidapi` crate, `eframe`/`egui`, `sha2`, `serde`/`serde_json`, `rust-i18n`.

**Spec:** `/home/changh/Projects/EA9-flash/docs/superpowers/2026-12-08-rust-installer-design.md` (read it first — the plan argues from it). Protocol reference: `E-mount-impl-on-Techart-EA9/tools/ea9flash.py`.

## Global Constraints

- App base `0x5000`; cfg region `[0x1C000, 0x1D000)`; app portion of any pseudo-image must be `< 0x17000` bytes; stream tail reaches `APP_BASE + (len/1024)*1024 + 1024 + 64` (≤ `0x1D440`); never write below `0x5000` or above `0x1D440`.
- HID: VID `0x0483`, PID `0x575A`; reports are unnumbered (64 B payload); magic `95 27 68 18`; commands `START=01 01`, `CHECK=02 02`, `READ=03 03`; READ replies are raw 64 flash bytes, no frame; DATA chunks are 64 B, tail pad is zero-filled.
- cfg fourcc (LE u32): `HOME`, `LEN2` (preset index), `HWV2` (1 or 2, absent→2), `CAL2`, `CALR`. Row = 256 B = 64 u32: `[type, v, v]` (`write2`: `[type, v1, v1, v2, v2]`); valid only if both copies agree; blank = `0xFF`.
- CALR journal: entries `{focal: u16, value: u16}` from word 0, append-only, latest entry wins; manual writes: focal ∈ the 27 lens-table focals, value ∈ `200..=4095`; full row fails loud.
- Unknown cfg row types are carried verbatim, never decoded, written, or reset.
- A device with an active `CAL2` sweep is refused for pseudo-writes (except explicit reset).
- Lens preset table: 27 entries, stride 364 B: `select_av: u16, focal_mm: u16, name: [u8;64] (NUL-padded, ASCII ≤ 63), optical: [u8;296]`. Focals (mm): 14, 15, 18, 21, 24, 25, 28, 32, 35, 40, 45, 50, 56, 60, 75, 80, 90, 100, 110, 135, 140, 160, 180, 200, 220, 250, 280. `select_av = 4096 + (256*n)/3` (truncated), `n = round(6*log2(f/10))` — see Task 4's pinned vector.
- Every write: atomic recovery bundle (original app+cfg bytes) saved before START, deleted only after successful verification; verification happens after replug, compares *decoded records* (cfg) and masks the LOG window `[0x16000, 0x1C000)` (debug images only).
- START version triplet comes from a manifest bound to the image sha256; CHECK-echo fallback only when the image is proven to match the installed firmware.
- Fail loud: every error names the failed step and the recovery action; no default-success.
- Comments in careful English prose, `why` over `what`.

## Review Focus

1. **Wrong image for the device** — user picks a random .bin (not EA9 firmware) and flashes it; expect a loud vector-table/structure refusal before any USB write. → Task 5 test.
2. **Calibration loss** — a pseudo-write on a device with real CALR/CAL2 silently discards them; expect verbatim carry proven by round-trip, and active-sweep refusal. → Task 3/6 tests.
3. **Power loss mid-write** — device left half-written; expect the recovery bundle path documented in the error and testable from the saved file. → Task 6 test.
4. **Sidecar drift** — name edits auto-applied to a different build whose slots moved; expect hash/schema mismatch refusal. → Task 7 test.
5. **CJK mojibake** — dynamic error strings render as boxes in zh; expect a test asserting every loaded locale key resolves and the bundled font glyph pass done in Task 10's manual check. → Task 8/10.

---

### Task 1: Workspace scaffold + core error type

**Files:**
- Create: `ea9up/Cargo.toml` (workspace), `ea9up/core/Cargo.toml`, `ea9up/core/src/lib.rs`, `ea9up/core/src/error.rs`, `ea9up/core/src/consts.rs`
- Create: `ea9up/cli/Cargo.toml` (bin `ea9up-cli`, depends on core), `ea9up/gui/Cargo.toml` (bin `ea9up-gui`, depends on core; eframe dep may be added in Task 10)
- Create: `ea9up/99-ea9up.rules` (udev: `SUBSYSTEM=="hidraw", ATTRS{idVendor}=="0483", ATTRS{idProduct}=="575A", MODE="0660", TAG+="uaccess"`)

**Interfaces:**
- Produces: `ea9up_core::Error` (thiserror enum: `NoDevice`, `MultipleDevices(Vec<String>)`, `Timeout`, `Protocol(String)`, `BadImage(String)`, `Refused(String)`, `Io(std::io::Error)`, `Verify { addr: u32, offset: usize }`), `pub type Result<T> = std::result::Result<T, Error>`; `consts` module: `APP_BASE: u32 = 0x5000`, `CFG_BASE: u32 = 0x1C000`, `CFG_LEN: u32 = 0x1000`, `APP_MAX: usize = 0x17000`, `VID: u16 = 0x0483`, `PID: u16 = 0x575A`, `MAGIC: [u8;4]`, `PAGE: usize = 64`.

- [ ] **Step 1:** Write `ea9up/core/src/error.rs` and `consts.rs` with the exact items above; `lib.rs` re-exports them.
- [ ] **Step 2:** Add to `core/src/lib.rs` a smoke test: `assert_eq!(consts::CFG_BASE - consts::APP_BASE, 0x17000)` (guards the arithmetic that once tripped a review).
- [ ] **Step 3:** Run `cargo test --workspace` from `ea9up/`. Expected: PASS (1 test).
- [ ] **Step 4:** Commit `chore: scaffold ea9up workspace with core error and constants`.

### Task 2: Transport trait + bootloader protocol

**Files:**
- Create: `ea9up/core/src/transport.rs` (trait + mock), `ea9up/core/src/bootproto.rs` (protocol client), `ea9up/core/src/transport_hid.rs` (hidapi impl)
- Test: `ea9up/core/tests/bootproto.rs`

**Interfaces:**
- Consumes: `consts`, `Error`.
- Produces:
  - `trait Transport { fn send(&mut self, payload: &[u8]) -> Result<()>; fn recv(&mut self, timeout_ms: u32) -> Result<[u8; 64]>; }` plus `MockTransport` (scriptable: queue of replies, records all sends).
  - `struct BootProto<T: Transport>` with: `new(T)`, `check() -> Result<(u8,u8,u8)>` (validates MAGIC+cmd echo), `read_at(addr: u32) -> Result<[u8;64]>` (raw reply, no frame), `start(version: (u8,u8,u8)) -> Result<()>`, `stream(&mut self, image: &[u8]) -> Result<()>` (64-B chunks incl. zero-filled tail through `limit = (len/1024)*1024 + 1024`, mirroring ea9flash.py's `pos <= limit` loop; each chunk must be acked by a `recv` or `Error::Timeout`), `dump(&mut self, base: u32, len: usize) -> Result<Vec<u8>>` (READ per page).
  - `hid()` constructor in `transport_hid.rs`: `fn open(vid: u16, pid: u16) -> Result<HidTransport>`; unnumbered reports (leading 0x00 stripped on write).

- [ ] **Step 1: Write the failing tests** in `core/tests/bootproto.rs` against `MockTransport`: (a) `check` returns the scripted version and sends `MAGIC + CMD_CHECK`; (b) `read_at(0x5000)` returns the scripted 64 bytes and sends `MAGIC + 03 03 + addr LE32`; (c) `stream` of a 130-byte image records 64+64+2 data chunks **plus** zero-filled tail chunks through offset 1024+64 and errors `Timeout` when an ack is missing; (d) a reply with a bad magic yields `Error::Protocol`.
- [ ] **Step 2:** `cargo test -p ea9up-core --test bootproto`. Expected: FAIL (module absent).
- [ ] **Step 3:** Implement `transport.rs`, `bootproto.rs`, `transport_hid.rs` (hid impl compiles but is only exercised on hardware; keep it ≤ 80 lines).
- [ ] **Step 4:** `cargo test -p ea9up-core`. Expected: PASS.
- [ ] **Step 5:** Commit `feat: bootloader protocol client with mock transport`.

### Task 3: cfg record codec + CALR journal

**Files:**
- Create: `ea9up/core/src/cfg.rs`
- Test: `ea9up/core/tests/cfg.rs`

**Interfaces:**
- Consumes: `consts`, `Error`.
- Produces:
  - `enum CfgValue { U32(u32), Pair(u32, u32), Journal(Vec<(u16, u16)>), Raw(Vec<u8>) }`
  - `fn fourcc(a: u8, b: u8, c: u8, d: u8) -> u32` (LE) and consts `T_HOME`, `T_LENS`, `T_HW`, `T_CAL`, `T_CALRES`.
  - `fn decode_row(row: &[u8; 256]) -> Option<(u32, CfgValue)>` — `None` for blank/other-type rows (type at +0 LE; `U32` valid iff words +4 and +8 agree; `Pair` iff +4==+8 and +12==+16, layout `[type,v1,v1,v2,v2]`; `Journal` only for `T_CALRES`: entries from word 0 while not `0xFFFF_FFFF`, latest-wins dedupe left to `journal_get`).
  - `fn decode_region(region: &[u8; 4096]) -> Vec<(u32, CfgValue, usize)>` (slot index included).
  - `fn encode_row_u32(t: u32, v: u32) -> [u8; 256]`; `fn encode_row_pair(t: u32, v1: u32, v2: u32) -> [u8; 256]`; `fn encode_calr(entries: &[(u16, u16)]) -> Result<[u8; 256]>` (0xFF-padded; error if > 32 entries or focal not in the 27-table focals or value ∉ 200..=4095).
  - `fn journal_get(entries: &[(u16,u16)], focal: u16) -> Option<u16>` (last wins).
  - `fn carry_verbatim(region: &[u8;4096], changed: &[(usize, [u8;256])]) -> [u8; 4096]` — new cfg region: unchanged slots byte-identical, `changed` keyed by slot index.

- [ ] **Step 1: Failing tests**: blank row decodes `None`; `encode_row_u32(T_LENS, 11)` round-trips; `Pair` with mismatched copies decodes `None`; CALR journal of `[(50,650),(50,700),(35,999)]` → `journal_get(50)==700`, `journal_get(35)==999`; `encode_calr` rejects value 199 and focal 51; `carry_verbatim` preserves an unknown-type row byte-for-byte while replacing slot 1.
- [ ] **Step 2:** Run. Expected: FAIL (module absent).
- [ ] **Step 3:** Implement `cfg.rs`.
- [ ] **Step 4:** Run. Expected: PASS.
- [ ] **Step 5:** Commit `feat: cfg record codec with verbatim carry and CALR journal`.

### Task 4: lens_table locate, verify, name patch

**Files:**
- Create: `ea9up/core/src/lens_table.rs`
- Test: `ea9up/core/tests/lens_table.rs`

**Interfaces:**
- Consumes: `Error::BadImage`.
- Produces:
  - `pub const FOCALS: [u16; 27]` (Global Constraints list, verbatim) and `pub fn select_av(focal_mm: u16) -> u16` (`4096 + (256*n)/3` truncated, `n = round(6.0*log2(focal_mm as f64 / 10.0))`).
  - `pub const ENTRY_LEN: usize = 364;`
  - `fn locate(app: &[u8]) -> Result<usize>` — scan every even offset for 27 consecutive entries whose `(select_av, focal_mm)` all match `FOCALS`/`select_av`; 0 or >1 matches → `Error::BadImage` (with match count in the message); returns the byte offset of entry 0.
  - `fn names(app: &[u8]) -> Result<Vec<String>>` (NUL-trimmed, lossy ASCII) and `fn patch_name(app: &mut [u8], off: usize, idx: usize, name: &str) -> Result<()>` (ASCII only, ≤ 63 bytes, NUL-padded in place — same length, layout never moves; non-ASCII → `Error::BadImage`).
- Pinned vector: `select_av(50) == 0x1300` (f/2.8… the 50 mm binds f/5.0 → n where av must equal the logged `0x1477`… do not trust this prose: pin by asserting the generated C agrees — assert `select_av` for all 27 focals equals the `avs` list from `E-mount-impl-on-Techart-EA9/tools/gen_optical.py` lines ~243 (run `python3 -c` to print them once and hard-code the 27 values as the test vector).

- [ ] **Step 1:** Generate the truth: run `python3 -c "import sys; sys.path.insert(0,'<firmware>/tools'); import gen_optical as g; print([hex(g.select_av(s if (s:=g.STOP_OVERRIDE.get(f,f/10)) or f/10)) for f in g.LENS_FOCALS])"` (adjust to the module's real API) and paste the 27 hex values into the test as `AVS`.
- [ ] **Step 2: Failing tests**: `select_av` matches `AVS` element-wise; `locate` finds the offset in a synthetic 364×27 buffer embedded at any even position; `locate` fails on a shuffled focal list; `patch_name` round-trips "Voigtlander 50/1.5" and pads with NULs; a 64-byte name and a "镜头" name both fail.
- [ ] **Step 3:** Run. Expected: FAIL.
- [ ] **Step 4:** Implement `lens_table.rs`.
- [ ] **Step 5:** Run. Expected: PASS.
- [ ] **Step 6:** Commit `feat: lens table locate/verify with name patching`.

### Task 5: pseudo-image composer + manifest

**Files:**
- Create: `ea9up/core/src/pseudo.rs`
- Test: `ea9up/core/tests/pseudo.rs`

**Interfaces:**
- Consumes: `consts`, `cfg::carry_verbatim`, `lens_table::locate`, `Error::BadImage`.
- Produces:
  - `fn compose(app: &[u8], new_cfg: &[u8; 4096]) -> Result<Vec<u8>>` — vector-table sanity (first word a valid SP in `0x20000000..0x20004000`), `app.len() < APP_MAX` else `BadImage`, output `app ++ 0xFF pad to 0x17000 ++ new_cfg`; asserts output length `0x18000`.
  - `struct Manifest { version: (u8,u8,u8), sha256: String }` with `fn load(path: &Path) -> Result<Manifest>` (JSON `{"version": "1.9.0", "sha256": "..."}`); `fn verify_hash(&self, image_path: &Path) -> Result<()>`; `fn matches_installed(&self, installed: (u8,u8,u8)) -> bool`.
  - `fn start_version(manifest: Option<&Manifest>, installed: (u8,u8,u8), image_hash_matches_installed: bool) -> Result<(u8,u8,u8)>` — manifest version if present; installed (echo) only when `image_hash_matches_installed`; else `Error::Refused` ("version unknown — supply a manifest").

- [ ] **Step 1: Failing tests**: compose on a synthetic vector-valid app of 100 bytes → exact expected output bytes at offsets 0, 0x1000, 0x17000; app of exactly `APP_MAX` → `BadImage`; SP `0x00000000` → `BadImage`; `start_version(None, (1,8,0), false)` → `Refused`; `start_version(None, (1,8,0), true)` → `(1,8,0)`; manifest version wins when provided.
- [ ] **Step 2:** Run. Expected: FAIL.
- [ ] **Step 3:** Implement `pseudo.rs`.
- [ ] **Step 4:** Run. Expected: PASS.
- [ ] **Step 5:** Commit `feat: pseudo-image composer with manifest-bound version`.

### Task 6: write pipeline (read-back → merge → bundle → flash → verify)

**Files:**
- Create: `ea9up/core/src/pipeline.rs`
- Test: `ea9up/core/tests/pipeline.rs`

**Interfaces:**
- Consumes: `BootProto`, `cfg::*`, `pseudo::compose`, `consts`.
- Produces:
  - `struct DeviceState { version: (u8,u8,u8), app: Vec<u8>, cfg: [u8; 4096] }`
  - `fn read_device<T: Transport>(proto: &mut BootProto<T>) -> Result<DeviceState>` (app `[0x5000,0x1C000)` + cfg region).
  - `enum CfgChange { SetLens(u8), SetHw(u32), ResetCal, SetExitPupil { focal: u16, value: u16 } }`
  - `fn apply_changes(state: &DeviceState, changes: &[CfgChange]) -> Result<[u8; 4096]>` — decodes the device cfg; `SetLens` idx < 27; `SetHw` ∈ {1,2}; active `CAL2` (decoded as a valid Pair) → `Error::Refused` unless the only change is `ResetCal`; `SetExitPupil` appends via `encode_calr` onto the decoded journal (full row → `Refused`); unknown rows carried verbatim; slot 0 (old HOME) untouched.
  - `fn write_params<T: Transport>(proto: &mut BootProto<T>, state: &DeviceState, app_for_flash: &[u8], new_cfg: &[u8;4096], bundle_dir: &Path) -> Result<()>` — saves `bundle_dir/recovery.bin` (original app+cfg, atomic write via temp+rename) before `start`+`stream`; caller re-opens the device after replug and calls:
  - `fn verify_write<T: Transport>(proto: &mut BootProto<T>, expected_cfg_records: &[(u32, CfgValue)], debug_image: bool) -> Result<()>` — re-reads app+cfg, masks LOG `[0x16000,0x1C000)` when `debug_image`, then compares **cfg by decoded records** (each expected record decodes equal; verbatim rows decode equal or byte-equal) and app by exact bytes minus LOG; mismatch → `Error::Verify`, and the error message must name `recovery.bin`.

- [ ] **Step 1: Failing tests** (all on `MockTransport` scripting CHECK/READ/ack replies): `read_device` assembles app+cfg from scripted pages; `apply_changes` refuses `SetLens(27)`, refuses `SetHw(3)`, refuses any change on a scripted active-CAL2 device except `ResetCal`; `write_params` writes `recovery.bin` before the first START (assert file exists + contents equal scripted original) and streams `compose(...)`; `verify_write` passes when the mock's post-replug flash equals expected, fails `Verify` when a CALR focal was flipped.
- [ ] **Step 2:** Run. Expected: FAIL.
- [ ] **Step 3:** Implement `pipeline.rs`.
- [ ] **Step 4:** Run. Expected: PASS.
- [ ] **Step 5:** Commit `feat: write pipeline with recovery bundle and record-level verify`.

### Task 7: sidecar (hash-bound name edits)

**Files:**
- Create: `ea9up/core/src/sidecar.rs`
- Test: `ea9up/core/tests/sidecar.rs`

**Interfaces:**
- Consumes: `lens_table::{FOCALS, select_av}`, `sha2`.
- Produces:
  - `struct Sidecar { image_sha256: String, schema: u32 /* = 1 */, entries: Vec<SidecarEntry> }`, `struct SidecarEntry { select_av: u16, focal_mm: u16, name: String }`.
  - `fn load(path: &Path) -> Result<Option<Sidecar>>` (missing file → `None`), `fn save(&self, path: &Path) -> Result<()>` (atomic temp+rename).
  - `fn can_apply(&self, image_sha256: &str, app: &[u8]) -> bool` — hash equal AND each entry's `(select_av, focal_mm)` matches `lens_table`'s computed pair for its slot (schema drift guard).
  - `fn apply(&self, app: &mut [u8], off: usize) -> Result<usize>` — patches matching slots, returns count; caller refuses the flash when `can_apply` is false and the user did not explicitly confirm migration.

- [ ] **Step 1: Failing tests**: save/load round-trip; `can_apply` false on hash mismatch; false when an entry's focal was edited to not match the table; apply patches only matching slots and returns 27 for a full sidecar.
- [ ] **Step 2:** Run. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run. Expected: PASS.
- [ ] **Step 5:** Commit `feat: hash-bound sidecar for lens-name edits`.

### Task 8: CLI front

**Files:**
- Create: `ea9up/cli/src/main.rs`
- Test: manual + reuse `cargo test -p ea9up-core`

**Interfaces:**
- Consumes: everything in core.
- Produces: subcommands `check`, `flash <image> [--manifest <m>]`, `read-params`, `write-params <image> (--lens <idx> | --hw <1|2> | --reset-cal | --exit-pupil <focal>:<value>)...`, `names <image> [--set <idx>=<name>...]`, `verify`. No clap: hand-rolled parser (surface is tiny); every error prints (i18n key, args) via `rust-i18n` with English fallback; exit code 1 on any error. Device discovery: if 0 or >1 adapters, print the exact remedy (`Error::NoDevice` / `MultipleDevices`).

- [ ] **Step 1:** Implement `main.rs` wiring the core calls; parameter parsing validates before touching USB.
- [ ] **Step 2:** `cargo build -p ea9up-cli` and run `ea9up-cli check` with no device plugged. Expected: clean `NoDevice` message, exit 1, no panic.
- [ ] **Step 3:** Commit `feat: CLI front over ea9up-core`.

### Task 9: UI prototype design (communication gate)

**Files:**
- Create: `ea9up/design/ui-mockup.html` (self-contained HTML/CSS mockup of all screens and states, zh + en toggle, no logic)

**Interfaces:**
- Consumes: the design doc's GUI section (device status / image picker + progress / parameter panel) and Review Focus #5's safety states.
- Produces: a **user-approved** layout that Task 10 implements unchanged. This task ends only when the user signs off in conversation.

- [ ] **Step 1:** Build the mockup covering: (a) idle state — device found / not found / multiple devices; (b) flash in progress with progress bar and the "camera must be disconnected" notice; (c) the locked state during START + the "replug now → verifying" flow; (d) parameter panel: 27-preset table with editable name cells, preset selector, hw 1/2, exit-pupil table per focal; (e) failure states (verify fail with recovery.bin hint). Both zh and en side by side or toggled.
- [ ] **Step 2:** Present the mockup to the user (open in browser or screenshot). Ask what's wrong or missing; iterate. At least one explicit round of feedback is REQUIRED before proceeding — if the user approves at first sight, record that approval.
- [ ] **Step 3:** Commit `design: UI mockup approved by user` and record the sign-off (date + summary of changes requested) in this plan file below the checkbox list.

### Task 10: GUI (egui/eframe) + i18n + CJK font — implements the approved mockup

**Files:**
- Create: `ea9up/gui/src/main.rs`, `ea9up/gui/src/ui.rs` (screens), `ea9up/gui/locales/zh.yml`, `ea9up/gui/locales/en.yml`, `ea9up/gui/assets/` (CJK font file: fetch Noto Sans SC subset once and commit it)
- Create: `ea9up/gui/build.rs` not needed — fonts load at runtime from `include_bytes!`.

**Interfaces:**
- Consumes: core pipeline; `rust_i18n::i18n!`, `t!` macro.
- Produces: single window with three sections (device status + version; image picker + flash button + progress; parameter panel: preset table with editable names, lens selector, hw 1/2, exit-pupil table per focal). Language switch (system locale default). Safety: once `write_params` starts, all inputs locked; status line instructs "replug now" and verify runs on reopen, confirming the same single adapter (path recorded at start).

- [ ] **Step 1:** Add eframe/rust-i18n deps; write `zh.yml`/`en.yml` covering every UI string incl. all error messages from `Error`'s Display paths (Review Focus #5); unit test: for every key used in code, `t!(key)` returns non-key output in both locales (a test that greps `t!(` occurrences against the locale files).
- [ ] **Step 2:** Implement UI wiring core calls on a background thread (channel → egui repaint); progress = chunk count / total.
- [ ] **Step 3:** `cargo test -p ea9up-gui` (i18n keys) passes.
- [ ] **Step 4:** Manual hardware pass (user runs): flash check on a real adapter; zh + en both render without boxes; START locks the window. Record results in the plan file.
- [ ] **Step 5:** Commit `feat: egui GUI with zh/en i18n and CJK font`.

### Task 11: docs, packaging, hardware acceptance

**Files:**
- Create: `ea9up/README.md` (install per-OS, udev rule, camera-must-be-disconnected warning, recovery-bundle explanation), `.github/workflows/build.yml` (matrix: windows-latest, macos-latest, ubuntu-latest; `cargo test --workspace` + `cargo build --release`; upload artifacts)
- Modify: `ea9up/99-ea9up.rules` (from Task 1) — reference it in README.

- [ ] **Step 1:** Write README and workflow.
- [ ] **Step 2:** `cargo test --workspace` green; `cargo build --release` on the host platform.
- [ ] **Step 3:** Hardware acceptance checklist (user executes, record outcomes here): (a) real flash of current firmware; (b) read-params shows the device's real preset/hw/exit-pupil; (c) write-params `--lens` on the *calibrated* device → replug → verify PASS → camera shows the new lens; (d) deliberate wrong-image refusal; (e) names edit + flash → camera shows new name; (f) after (c), on-device sweep still intact (CALR journal unchanged where expected).
- [ ] **Step 4:** Commit `docs: ea9up readme, udev, CI`.

---

## Self-review notes

- Spec coverage: approaches (pseudo-image), all resolved builder-check items, Fable findings (wrong-image guards T5, recovery bundle T6, active-CAL2 refusal T6, tiered decode T3, sidecar binding T7, GUI locks + CJK T10, 0x1D440 tail T2) plus the user-added UI prototype gate (T9, hard sign-off before any GUI code) — each maps to a task.
- Types consistent across Tasks 2→6 (BootProto/DeviceState/CfgValue names checked).
- Proportion: bodies omitted where signatures+tests determine them; pinned constants live in Global Constraints once.
