# Rust cross-platform installer (ea9up) — design (2026-12-08)

## Intent and why

The only PC flashing tool today is `tools/ea9flash.py` (developer-oriented,
Python) and the C# WinForms `tools/win_updater` (Windows-only, no lens-name
editing shipped). Goal: one Rust CLI, `ea9up`, that runs on Windows, macOS
and Linux and lets a normal user:

1. flash application firmware to the adapter,
2. read the device's current parameters (per-preset lens names, chosen lens
   preset, hardware version, exit-pupil calibration results),
3. set parameters: edit the 27 preset slot names (per
   `2026-12-07-updater-lens-name-design.md`), select the lens preset, set
   the hardware version, and write exit-pupil distance values per focal.

## Goals / non-goals

Goals:
- Single static-ish binary per platform; no Python, no .NET runtime.
- Never touches the bootloader region or bootloader protocol — the
  bootloader always remains the "accepts any image" safety net.
- Preserve exit-pupil calibration across flashes (it lives in cfg at
  0x1C000, outside the image stream's reach — verified in the 2026-12-07
  doc).

Non-goals (this project):
- No app-firmware USB channel (the "option 2" discussed 2026-12-08 was
  explicitly rejected for timing risk and USB lifecycle complexity).
- No arbitrary cfg-row writes beyond the settable types below.
- No on-device calibration driving (the exit-pupil sweep gesture stays
  on-camera); the tool only reads/writes the stored results.

Anti-goals (failure even if it works):
- Any path that could erase or overwrite the bootloader (0x0000–0x5000).
- Silent loss of the CALR journal on a flash or a name edit.

## Constraints

- Bootloader protocol is fixed: `CHECK`, `START(version)`, `READ(addr)`,
  then a linear, address-less DATA stream written from the app base
  (0x5000) upward. 1 KiB tail pad protocol requirement (see ea9flash.py).
- cfg region 0x1C000–0x1CFFF: 16 rows × 256 B. Row layouts in `src/cfg.h`.
  Settable: `LEN2` (preset index), `HWV2` (hw version), `CAL2` (sweep
  state — only for reset), `CALR` (per-focal exit-pupil journal). Not
  touched: `HOME`, `CALR` semantics must match `cfg_cal_put` (append-only,
  {focal u16, value u16}, latest wins).
- Lens names are NOT cfg: they are `lens_table[].name[64]` inside the app
  image (see 2026-12-07 doc) — edited by patching the image before flash,
  persisted in a sidecar JSON, re-applied on every flash.
- The DATA stream starts at 0x5000 and is linear, so writing cfg rows
  requires an image spanning 0x5000…(0x1D000): the full app binary plus
  padding plus the desired cfg region.
- HID device VID/PID as in ea9flash.py (0483:575A); Linux needs a udev
  rule (shipped as a file + README instruction); macOS/Windows need none.
- Verify every flash by reading back: `READ` the written spans and compare.
  Flash failure must fail loud, never print success.

## Approaches considered (parameter write path)

1. **Extend bootloader with a cfg WRITE command** — clean semantics, but
   requires reflashing the bootloader once, which normal users cannot
   recover from if it fails. REJECTED by the user (brick risk).
2. **App firmware opens its own USB** — best UX, rejected for servo/UART
   timing risk on the 48 MHz SAMD21 and USB lifecycle complexity.
3. **Pseudo-image via the existing START path** (CHOSEN): compose
   [app binary][pad to 0x1C000][new cfg region image][pad to protocol
   tail], flash as a normal image. No bootloader change. Failure mode is
   benign: a bad write leaves the bootloader intact and a reflash of the
   correct firmware recovers; the tool reads back and verifies before
   declaring success.

Source of the app-binary part of a pseudo-image: the user-supplied
`--image build/ea9-rebuild.bin` (required for any cfg write, so the
installed firmware version and the cfg data are always consistent). The
tool verifies the image's lens-table structure before patching names, per
the 2026-12-07 design.

## Decided how-it-gets-made

- Language Rust (stable), crate `hidapi` (rusb-based; covers Win/macOS/
  Linux HID access without driver installs on Win/mac).
- **GUI is the primary interface**: egui via `eframe` — pure Rust, one
  self-contained binary per platform, no WebView/packaging step. Screens:
  device status + firmware version; image picker with flash progress bar;
  the 27-preset list with editable names; parameter area (preset
  selection, hardware version, exit-pupil results table per focal).
  A thin CLI (`check`, `flash`, `dump`, `read-params`, `write-params`)
  stays available for CI and debugging; both share the same library core
  (`ea9up-core`), GUI and CLI are thin fronts.
- **i18n: Simplified Chinese and English**, for all GUI strings and error
  messages. Lightweight table-based approach (`rust-i18n` or equivalent
  compile-time YAML/locale strings; no ICU, no runtime service). Language
  follows the OS locale by default, switchable in the GUI. The binary must
  bundle a CJK-capable font (e.g. a Noto Sans SC subset) — egui's default
  fonts have no CJK glyphs and Chinese text renders as boxes without it.
  The CLI may stay English-only (debug/CI tool) — builder's call.
- Read path: `CHECK` → `READ(addr)` per 64-byte page (same as
  ea9flash.py's --dump), decode cfg rows and lens-table names from the app
  image dump.
- Write path (see approaches) with mandatory read-back verification of
  every written span, and a preflight `CHECK` of the image's lens-table
  layout when names are patched.
- Sidecar JSON `ea9up.json` next to the image stores name edits; applied
  on every flash, matching the 2026-12-07 design so the C# updater's data
  shape stays compatible in spirit.
- Repo layout: `tools/ea9up/` (cargo project), CI-able with plain
  `cargo build --release`; a `tools/ea9up/99-ea9up.rules` udev file for
  Linux.
- Host-side unit tests for the pure logic (cfg row encode/decode, image
  composition, name patching, CALR journal merge) with `cargo test`; the
  HID transport is thin and exercised on hardware.

## Builder check — resolved questions (2026-12-08)

- **Erase semantics**: SAMD21 programs on 64-byte pages and erases on
  256-byte rows; erase-before-program is proven by the normal update
  workflow (reflashing a device that already runs firmware over the same
  pages is the C# updater's everyday operation). Tail pad bytes are sent
  as zero-filled reports — zeros PROGRAM bits cleared, they are not
  no-ops; that is fine because 0x1D000–0x20000 is flash unused by either
  image (nvm.h). The reference send loop (`pos <= limit`) sends 64 bytes
  past the next-KiB boundary, so a pseudo-image's write can reach
  **0x1D440**; the tool must reserve and verify that span, not "~0x1E000".
- **CALR concurrency**: none — in bootloader mode the app is not running,
  so nothing appends between the tool's READ and START. The merge base is
  always the cfg region read back from the device at insert time (never a
  sidecar or cache).
- **CALR torn-write**: a whole-row erase+rewrite loses the append-only
  journal's power-loss safety net; verbatim carry is not a data-safety
  guarantee, only a value guarantee. The tool must therefore keep an
  **atomic recovery bundle** (the original app+cfg bytes read at insert)
  on disk until read-back verification succeeds; after any failure or
  power loss the recovery is "reflash the bundle", not "redo the sweep".
- **CAL2 on a normal write-params**: a device with an *active* CAL2 sweep
  is refused for normal pseudo-writes (the app's boot would resume/finish
  the sweep and rewrite CAL2/CALR — see next section); `--reset-cal` is
  the only path that writes a cleared sweep state.
- **read-params decode guarantees are tiered**: known cfg rows (LEN2,
  HWV2, CAL2, CALR) decode against the known schema; **unknown row types
  or unknown schema versions are carried verbatim and never written,
  reset, or "decoded"** — LEN2 exists precisely because an old index must
  not be reinterpreted. Manual CALR writes accept only focals present in
  the current lens table and values in the firmware's 200..4095 range;
  a full journal fails loud, no silent compaction. Lens-name decode reads
  the app image's lens_table, verifies its structure (select_av/focal_mm)
  and fails loud with "flash current firmware first" on mismatch — no
  best-effort decode.

**Open hardware precondition**: RESOLVED 2026-12-08 (tools/smoke96k.py on
hardware): the bootloader accepted a 99,328-byte stream (0x5000 → 0x1D400)
and every byte verified after replug, including the full cfg region
rewrite and the zero-filled tail pad. Two measured facts the Rust tool
must respect:
- **Read-back verification must happen after the device reboots** — right
  after the stream ends the bootloader jumps to the app, and reads during
  that transient return garbage (the first smoke run's read-back was all
  but worthless; after replug everything matched). The tool should tell
  the user to replug, then verify.
- The debug image rewrites the LOG window (0x16000–0x1C000) after boot;
  verification must mask that window out (the release image cannot).
- Caveat: the test device's cfg region was blank. On a device holding
  real calibration data, the first real write-params flash should still be
  treated as the final confirmation (read-back compare is built in).

## Fable review — adopted findings (2026-12-08)

The review's one "blocker" was a false alarm: smoke96k.py's APP_SPAN value
was correct (0x17000); only its comment said 0x18000, which the reviewer
read as the value. Comment fixed; the cfg bytes did land at 0x1C000.
Everything below was adopted into the decisions above:

- **App boot rewrites cfg on restore.** `lens_cfg_boot` normalizes a
  missing/out-of-range LEN2 to the default (writing it), and
  `lens_cal_boot` resumes an active sweep (rewriting CAL2, possibly
  appending CALR). Consequences: (a) cfg verification after replug must
  compare *decoded records*, not raw bytes — boot-time writes are
  legitimate; (b) a device with an active CAL2 sweep is refused for
  normal pseudo-writes (item above); (c) LEN2 written by the tool is
  always a valid index, so boot normalization never fights it.
- **Wrong-image guards on every write, not just name patches**: app
  portion must be < 0x17000 (cfg base minus app base), vector table
  sanity-checked, schema verified when names/params are involved. The
  START version triplet comes from a manifest bound to the image hash;
  the CHECK echo fallback is only allowed when the tool has proven the
  image matches the installed one.
- **Sidecar binding**: the sidecar stores the source image hash, table
  schema, and each entry's (select_av, focal_mm); auto-apply is refused
  on hash/schema mismatch and requires explicit migration. Saves are
  atomic and happen before START.
- **GUI safety states**: once START begins, close/cancel/image-switch/
  device-change are locked; post-replug verification must confirm it is
  talking to the same single adapter; the GUI states up front that the
  camera must be physically disconnected (HID cannot detect dual-power).
- **CJK font coverage** must include dynamically composed strings and
  error paths, not just static labels.

## What's left to the builder

- Exact CLI flag names and output formatting.
- Whether to reuse the C# sidecar file name/shape or define `ea9up.json`
  fresh (spirit-compatible is enough; no migration requirement).
- Chunking/pacing of READ commands (follow ea9flash.py timings).
- Error taxonomy: every failure mode prints which step failed and what to
  do (esp. "reflash correct firmware to recover" after a failed cfg write).
- CAL2 reset semantics: expose as `write-params --reset-cal` only (a
  half-written sweep must not be craftable by hand).
