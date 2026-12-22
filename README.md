# GlassHUD

**[English](README.md)** · **[Русский](README.ru.md)** · **[简体中文](README.zh-CN.md)**

Lightweight, minimalist Windows monitoring overlay for FPS, CPU, GPU, RAM, VRAM, and wireless mouse battery, written in Rust with near-zero background overhead.

![GlassHUD Demo](docs/media/glasshud_demo.gif)

![GlassHUD Preview](docs/media/glasshud_preview.png)

## Features
- **FPS, Frametime & 1% Low** via native Windows ETW (`DXGI` + `D3D9` + `DXGKRNL`) with zero DLL injection (anti-cheat safe).
- **CPU / RAM**: utilization, clock speed (APERF/MPERF via PawnIO or OS fallback), temperature, and power draw.
- **GPU / VRAM**: native NVML (NVIDIA) and ADL2 (AMD) + automatic PDH fallback for VRAM.
- **Wireless Mouse Battery (`MOUSE`)** with zero impact on 1000–8000 Hz polling rates:
  - **Logitech HID++ 2.0** (G Pro X Superlight 1/2, G305, G502 X, MX Master 3S, Lightspeed / Bolt / Unifying).
  - **Razer Wireless** (Viper V2/V3 Pro, DeathAdder V3 Pro, Basilisk V3 Pro, Orochi V2, etc.).
  - **Beken / Xenta 2.4G** (`VID 0x1D57`) — passive event-driven overlapped HID.
  - **Universal Windows PnP / Bluetooth LE** (`DEVPKEY_BATTERY_LEVEL`) — any Bluetooth mouse.
- **Glass UI** (Acrylic / Blur / Clear), compact / horizontal / vertical layouts, live settings window or `config.toml`, and "Games only" mode.

## Download
Grab `GlassHUD_Setup.exe` from [GitHub Releases](../../releases/latest).

## Build from Source
Requires Windows 10/11 and [Rust](https://rustup.rs/) (MSVC toolchain).

```powershell
cargo build --release
cargo test
```

### Building the Installer (`dist\GlassHUD_Setup.exe`)
1. Place `PawnIO_setup.exe` into `vendor_dl\PawnIO_setup.exe`.
2. Run:
```powershell
.\build_release.ps1
```

## Requirements & Permissions
- **ETW FPS** requires Administrator privileges (the installer creates a Windows Task Scheduler task to launch without UAC prompts).
- **CPU temperature & power** use the signed [PawnIO](https://pawnio.eu/) driver (module license in `assets/PawnIO.Modules.COPYING`).

## License
MIT — see [LICENSE](LICENSE).
