# EA9-flash

Techart LM-EA9 自动对焦转接环的自定义固件与刷机工具集：固件（E-mount 移植到 Techart EA9）+ 跨平台刷机/参数工具 **ea9up**。

固件源码：[unclemate/E-mount-impl-on-Techart-EA9](https://github.com/unclemate/E-mount-impl-on-Techart-EA9)

[English](README.md)

> ⚠️ 刷机过程中严禁触碰 bootloader 区——bootloader 永不被刷写，失败时始终可通过重刷恢复。

## 仓库结构

```
EA9-flash/
  ea9up/        刷机工具（Rust workspace）
    core/       协议、cfg 编解码、镜头库、写入管线等全部逻辑
    cli/        ea9up-cli — 命令行前端（英文）
    gui/        ea9up-gui — egui 图形界面（中/英）
  99-ea9up.rules  Linux udev 规则
```

## 固件刷写（概览）

1. 从 `releases/` 选择镜像（如 `ea9-2.10.1-release.bin`，务必用 release 镜像，debug 镜像会侵蚀参数区）。
2. 用 GUI 或 CLI 刷写：

```bash
ea9up-cli flash releases/ea9-2.10.1-release.bin --manifest releases/ea9-2.10.1-manifest.json
ea9up-cli verify releases/ea9-2.10.1-release.bin
```

- 连接时只接一个转接环，相机必须物理断开。
- 写入前工具会自动备份原固件+参数到 `/tmp/ea9up-recovery/recovery.bin`。
- 写参数后需拔插 USB，工具自动校验。

更多细节（GUI 使用、参数编辑、镜头预设、故障排查）见 [`ea9up/README.md`](ea9up/README.md)。

## 构建 ea9up

```bash
cd ea9up
cargo build --release
cargo test --workspace
```

仅需 Rust 工具链；Linux 下 hidapi 依赖系统 `libudev`（装 `libudev-devel`）。

## Linux 权限

```bash
sudo cp 99-ea9up.rules /etc/udev/rules.d/
sudo udevadm control --reload && sudo udevadm trigger
# 然后拔插转接环
```

## 许可

本项目基于 [GPL-3.0](LICENSE) 授权。
