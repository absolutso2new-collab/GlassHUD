# GlassHUD

**[English](README.md)** · **[Русский](README.ru.md)** · **[简体中文](README.zh-CN.md)**

轻量、极简的 Windows 性能监控悬浮窗，使用 Rust 编写，近乎零后台占用，支持监控 FPS、CPU、GPU、RAM、VRAM 和无线鼠标电量。

![GlassHUD Demo](docs/media/glasshud_demo.gif)

![GlassHUD Preview](docs/media/glasshud_preview.png)

## 功能特性
- **FPS、帧时间与 1% Low**：基于原生 Windows ETW（`DXGI` + `D3D9` + `DXGKRNL`），无需向游戏注入 DLL，安全兼容反作弊。
- **CPU / RAM**：使用率、频率（通过 PawnIO 读取 APERF/MPERF 或系统回退）、温度与功耗。
- **GPU / VRAM**：原生支持 NVML（NVIDIA）与 ADL2（AMD），并带自动 PDH 显存回退。
- **无线鼠标电量（`MOUSE`）**：不影响 1000–8000 Hz 轮询率：
  - **Logitech HID++ 2.0**（G Pro X Superlight 1/2、G305、G502 X、MX Master 3S、Lightspeed / Bolt / Unifying）。
  - **Razer 无线鼠标**（Viper V2/V3 Pro、DeathAdder V3 Pro、Basilisk V3 Pro、Orochi V2 等）。
  - **Beken / Xenta 2.4G**（`VID 0x1D57`）— 事件驱动被动监听。
  - **通用 Windows PnP / Bluetooth LE**（`DEVPKEY_BATTERY_LEVEL`）— 支持所有蓝牙鼠标。
- **毛玻璃 UI**（Acrylic / Blur / Clear），支持紧凑 / 水平 / 垂直布局、可视化设置界面或 `config.toml` 配置，以及“仅在游戏时显示”模式。

## 下载
在 [GitHub Releases](../../releases/latest) 下载 `GlassHUD_Setup.exe`。

## 从源码构建
需要 Windows 10/11 和 [Rust](https://rustup.rs/)（MSVC 工具链）。

```powershell
cargo build --release
cargo test
```

### 构建安装程序（`dist\GlassHUD_Setup.exe`）
1. 将 `PawnIO_setup.exe` 放入 `vendor_dl\PawnIO_setup.exe`。
2. 运行：
```powershell
.\build_release.ps1
```

## 系统要求与权限
- **ETW FPS** 需要管理员权限（安装程序会自动创建 Windows 计划任务以实现无 UAC 弹窗启动）。
- **CPU 温度与功耗**依赖已签名的 [PawnIO](https://pawnio.eu/) 驱动（模块许可见 `assets/PawnIO.Modules.COPYING`）。

## 许可证
MIT — 详见 [LICENSE](LICENSE)。
