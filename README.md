# EA9-flash

Custom firmware and flashing toolkit for the Techart LM-EA9 autofocus
adapter: firmware (E-mount ported to the Techart EA9) plus **ea9up**, a
cross-platform flashing / parameter tool.

Firmware source: [unclemate/E-mount-impl-on-Techart-EA9](https://github.com/unclemate/E-mount-impl-on-Techart-EA9)

[简体中文](README.zh-CN.md)

> ⚠️ Never touch the bootloader region when flashing — the bootloader is
> never written, so a failed flash can always be recovered by reflashing.

## Repository layout

```
EA9-flash/
  ea9up/        flashing tool (Rust workspace)
    core/       all logic: protocol, cfg codec, lens DB, write pipeline
    cli/        ea9up-cli — command-line front (English)
    gui/        ea9up-gui — egui window (zh/en)
  99-ea9up.rules  Linux udev rules
```

## Flashing firmware (overview)

1. Pick an image from `releases/` (e.g. `ea9-2.10.1-release.bin` — always
   use a release image; debug images corrupt the parameter area).
2. Flash with the GUI or the CLI:

```bash
ea9up-cli flash releases/ea9-2.10.1-release.bin --manifest releases/ea9-2.10.1-manifest.json
ea9up-cli verify releases/ea9-2.10.1-release.bin
```

- Connect exactly one adapter; the camera must be physically disconnected.
- Before any write, the tool backs up the original firmware + parameters to
  `/tmp/ea9up-recovery/recovery.bin`.
- After a parameter write, unplug and replug USB — verification runs
  automatically.

More details (GUI usage, parameter editing, lens presets, troubleshooting)
in [`ea9up/README.md`](ea9up/README.md).

## Building ea9up

```bash
cd ea9up
cargo build --release
cargo test --workspace
```

Only a Rust toolchain is needed; on Linux hidapi uses the system `libudev`
(install `libudev-devel` if asked).

## Linux permissions

```bash
sudo cp 99-ea9up.rules /etc/udev/rules.d/
sudo udevadm control --reload && sudo udevadm trigger
# then unplug and replug the adapter
```

## License

Released under [GPL-3.0](LICENSE).
