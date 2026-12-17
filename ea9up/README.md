# ea9up — LM-EA9 installer

Cross-platform (Windows / macOS / Linux) installer for the Techart LM-EA9
autofocus adapter: flash firmware, choose the lens preset, edit lens names,
and set exit-pupil distances — never touching the bootloader.

```
ea9up/
  core/   all logic: bootloader protocol, cfg codec, lens table, write pipeline
  cli/    ea9up-cli     — thin command front (English only)
  gui/    ea9up-gui     — egui window, zh/en, implements the approved mockup
```

## Font

`gui/assets/HarmonyOS-SC-subset.ttf` is a subset (~80 KB) covering exactly the
characters in `font-chars.txt` (all of zh.yml + ASCII).  After editing a
locale, regenerate the subset with pyftsubset (pip fonttools) over the new
character set -- the unit test `font_tests::...` fails when it goes stale.

## Build

```bash
cargo build --release      # from ea9up/
cargo test --workspace
```

No system dependencies beyond a Rust toolchain (hidapi is linked by the
`hidapi` crate; on Linux it uses the system `libudev`/hidraw — install
`libudev-devel`/`libudev-dev` if the build asks for it).

### Web firmware directory

The wasm build does not use the local file picker: it loads the firmware
list from `firmware/index.json` relative to the page URL (Trunk copies
`gui/firmware/` to `dist/firmware/`). Publish new firmware by adding the
`.bin` and its manifest there and listing it in `index.json`:

```json
{
  "firmwares": [
    { "name": "EA9 2.10.1", "image": "ea9-2.10.1-release.bin",
      "manifest": "ea9-2.10.1-manifest.json" }
  ]
}
```

`image` and `manifest` are file names under `firmware/` (absolute / full
URLs are also accepted). Native builds keep the local file dialog.

## Install

- **Windows / macOS**: run the built `ea9up-gui` binary; no driver needed.
- **Linux**: copy `99-ea9up.rules` to `/etc/udev/rules.d/`, then
  `sudo udevadm control --reload && sudo udevadm trigger`, and replug.

## Using the GUI

1. Connect **exactly one** adapter by USB. The camera must be **physically
   disconnected** — the tool cannot detect a camera attached at the same
   time, and two power sources fight.
2. Pick the firmware `.bin` (built from E-mount-impl-on-Techart-EA9), then
   *Flash firmware*.
3. Edit the dial-stop table (f/1.4–f/28): focal, lens name, exit pupil.
   *Save* writes the sidecar (`ea9up.json` beside the image, hash-bound —
   names re-apply automatically on the next flash of the same image);
   *Save & write to device* writes preset / hardware version / exit-pupil
   entries to the device.
4. After any write the window locks and asks you to **replug**; verification
   runs automatically when the device re-enumerates.

## Safety model

- The bootloader is never flashed and its protocol is never extended — a
  failed write can always be recovered by reflashing.
- Before any parameter write, the tool saves the device's original
  firmware + parameters to `/tmp/ea9up-recovery/recovery.bin`. If a write
  fails or power is lost mid-write, reflash that bundle (or the original
  image — parameters travel with it) to restore the device.
- A device with a calibration sweep in flight refuses parameter writes;
  finish or reset the sweep on the camera first.
- A device whose cfg rows use an unknown schema is refused, never guessed.

## CLI

```
ea9up-cli check
ea9up-cli flash <image> --manifest manifest.json
ea9up-cli read-params
ea9up-cli names <image> --set 11="Summicron 50"
ea9up-cli write-params <image> --lens 11 --hw 2 --exit-pupil 35:650
ea9up-cli verify <image>
```

`--manifest` is a JSON `{"version": "1.9.0", "sha256": "..."}` binding the
START version triplet to the image hash.

## Troubleshooting

- **"No adapter found" but it is listed in lsusb**: permission problem —
  install `99-ea9up.rules`, then **unplug and replug** (the ACL is granted
  at plug time; `udevadm trigger` alone is not enough).
- **CHECK reports 0.0.0 and READ echoes the request frame**: the bootloader
  is wedged (usually after a USB session was interrupted mid-stream).
  Reflashing any valid image resets it — nothing is lost.

## Hardware notes (measured, see docs/superpowers)

- The bootloader accepts ~99 KB streams (proven 2026-12-08); read-back
  verification is only meaningful after a replug.
- The debug image rewrites flash at 0x16000–0x1C000 after boot
  (diagnostic trail); the release image provably cannot write there.
