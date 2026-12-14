# mechrevo-cc

使用 **Rust + egui + 原生 Windows COM/WMI** 重写的轻量级 **机械革命控制中心 (MECHREVO Control Center)** 替代版。

## 为什么重写？

原版机械革命控制中心采用 Python 3.6 + PyInstaller + PyQt5 + .NET CLR 打包，静置状态下主线程仍每 100ms 同步查询 WMI 并重绘样式/解码 PNG，外加高频风扇动画定时器与多进程轮询，导致空载 CPU 占用高达 ~80% 单核、内存占用 ~350 MB。

本工具直接通过 Windows 原生 COM (`IWbemServices`) 复用单条 `root\WMI` 长连接，在后台线程按需执行控制指令与低频轮询，界面采用硬件加速按需重绘：

- **单文件体积**：约 3.3 MB（无外部 DLL/运行库依赖）
- **空载 CPU 占用**：趋近 0%
- **暗色原生标题栏** + 内嵌 UAC 管理员提权清单

## 主要功能

- **模式设置**：节能模式 / 均衡模式 / 性能模式切换，CPU 温度、内存与系统盘实时监控
- **风扇控制**：单/双风扇实时转速 (RPM) 监控，支持自动 (EC 固件温控)、自定义 (35%–100% 占空比)、最大满速
- **功能设定**：模式切换 OSD 图标提示开关、CPU Turbo 开关（性能模式可用）
- **常规信息**：操作系统、处理器、主板、BIOS 版本、显示器分辨率/缩放、内存/磁盘、OSD 版本，支持中/英文切换

## 底层 WMI 接口说明

所有硬件控制均调用主板 ACPI/WMI 提供的 `root\WMI` → `PowerSwitchInterface.InstanceName='ACPI\PNP0C14\IP3POWERSWITCH_0'`：

| 功能 | 方法 | 参数 / 返回 |
| :--- | :--- | :--- |
| 读取/切换电源模式 | `GetPowerMode` / `SetPowerMode` | `PowerMode`: `0`=均衡, `1`=性能, `2`=节能 |
| 读取风扇转速 | `GetFanControl` | `FanNumber=1` → `FanDuty` 低 16 位风扇 1，高 16 位风扇 2 |
| 控制风扇策略 | `SetFanControl` | `FanDuty`: `101`=自动(交还EC), `35..=100`=手动占空比, `100`=最大 |
| 读取 CPU 温度 | `GetHwTemp` | `HwTempType=1` → `Temp & 0xFF` |
| 读取/设置功能开关 | `GetFeatureValue` / `SetFeatureValue` | `Reserved1=1` OSD 开关，`Reserved1=5` CPU Turbo 开关 |

## 编译构建

需要 Windows + Rust (`x86_64-pc-windows-msvc`) 工具链：

```powershell
cargo build --release
```

编译产物位于 `target\release\mechrevo-cc.exe`，运行需管理员权限（已内嵌 `requireAdministrator` manifest，双击自动弹出 UAC）。
