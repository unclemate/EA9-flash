# EA9-flash 项目教训

## 协议与设备行为（SAM MCU boot 协议，HID 0483:575A）

1. **应答方永远是 bootloader，不是 app**。固件 app 没有 USB 处理器（startup_samd21.c USB 中断为 Dummy）；boot 协议 CHECK 的版本号是 bootloader 从 app 镜像元数据读的。版本 0.0.0 = app 镜像无效/缺失，不是"应用处于启动窗口"。
2. **START+stream 必须在全新打开的 HID 句柄上进行**：同一句柄上 START 之前做过任何 READ（哪怕一次 check/短 dump），后续 stream 就会失步，垃圾数据被写进 flash（2026-12-10 实证：写前读 cfg → 落盘内容变成 MAGIC+地址派生模式，且拔插后原样保留=物理内容）。CLI/GUI 写入路径均已改为"读句柄用完即弃，重开句柄再写"。
3. **大区域 dump（整个 app 区 ~92KB）会把设备打进失步态（wedged）**：READ 应答流错位，之后读回的数据不可信。短读（如 diag 逐槽 16B）一直稳定正常。
4. **`0x18682795` 是 boot 协议 MAGIC**（consts.rs `MAGIC = [0x95,0x27,0x68,0x18]` 小端同值），不是固件诊断魔数。固件真正的 `EM_DIAG_MAGIC` 是 `0x544F5250`（"PROT"）。曾把失步的协议帧误判为"固件寻原点期间的诊断罐头帧"，导致排查方向偏离数小时。
5. **写参数前绝不能信任单次 dump**。cfg 毁坏的根因：把失步 dump 经 `carry_verbatim` 原样写回，把伪造数据烧进了 flash。防护手段：同一地址连续读两次，不一致/含 boot MAGIC 即视为不可信；或用 `write-params --fresh` 从零合成 cfg 区。

## 排查方法论

6. **先核实"魔法值"的来源再立理论**：一个 32 位常数可能是多个组件的合法值，碰到"眼熟的数据"先 grep 两边代码库确认归属，再决定它证明了什么。
7. **验证实验优先于修复尝试**：diag 例子的"同地址连读 N 次 + 多地址对比"模式（稳定=可信；随地址变化=合成帧）一次实验就终结了数轮猜测。
8. **必要时绕开既有管线**：`read_device` 的大 dump 本身会触发故障时，用一次性 example（freshwrite.rs）跳过 dump 直接组流写入，比反复重试既有路径更快。

## 工具链备忘

- 固件编译：`make TOOLCHAIN=/usr/bin/arm-none-eabi-`（~/opt/arm-gcc 已不存在）；release 镜像 `build/ea9-rebuild-release.bin`（debug 镜像的诊断尾迹会侵蚀参数区，禁止刷 debug）。
- CLI 真实路径：`ea9up/target/release/ea9up-cli`（仓库根无 Cargo.toml）。
- 刷机过程中**严禁刷写 bootloader 区**（用户红线）。
