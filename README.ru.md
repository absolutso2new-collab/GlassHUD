# GlassHUD

**[English](README.md)** · **[Русский](README.ru.md)** · **[简体中文](README.zh-CN.md)**

Лёгкий и минималистичный оверлей мониторинга FPS, CPU, GPU, RAM, VRAM и заряда беспроводной мыши для Windows, написанный на Rust с нулевой фоновой нагрузкой.

![GlassHUD Demo](docs/media/glasshud_demo.gif)

![GlassHUD Preview](docs/media/glasshud_preview.png)

## Возможности
- **FPS, Frametime и 1% Low** через нативный ETW (`DXGI` + `D3D9` + `DXGKRNL`) без инжекта DLL в игры (безопасно для античитов).
- **CPU / RAM**: нагрузка, частота (APERF/MPERF через PawnIO или системный fallback), температура и энергопотребление.
- **GPU / VRAM**: нативный NVML (NVIDIA) и ADL2 (AMD) + автоматический PDH fallback для VRAM.
- **Заряд беспроводной мыши (`MOUSE`)** без задержек и без влияния на 1000–8000 Hz polling rate:
  - **Logitech HID++ 2.0** (G Pro X Superlight 1/2, G305, G502 X, MX Master 3S, Lightspeed / Bolt / Unifying).
  - **Razer Wireless** (Viper V2/V3 Pro, DeathAdder V3 Pro, Basilisk V3 Pro, Orochi V2 и др.).
  - **Beken / Xenta 2.4G** (`VID 0x1D57`) — пассивный event-driven overlapped HID.
  - **Универсальный Windows PnP / Bluetooth LE** (`DEVPKEY_BATTERY_LEVEL`) — любые Bluetooth-мыши.
- **Стеклянный UI** (Acrylic / Blur / Clear), компактный / горизонтальный / вертикальный режимы, настройка прямо в окне или через `config.toml`, режим «Только в играх».

## Скачать
Установщик `GlassHUD_Setup.exe` доступен в разделе [GitHub Releases](../../releases/latest).

## Сборка из исходников
Требуется Windows 10/11 и [Rust](https://rustup.rs/) (MSVC toolchain).

```powershell
cargo build --release
cargo test
```

### Сборка установщика (`dist\GlassHUD_Setup.exe`)
1. Поместите `PawnIO_setup.exe` в `vendor_dl\PawnIO_setup.exe`.
2. Запустите:
```powershell
.\build_release.ps1
```

## Требования и права
- Для **ETW FPS** требуются права администратора (установщик создаёт задачу планировщика Windows для запуска без UAC).
- Для **температуры и мощности CPU** используется подписанный драйвер [PawnIO](https://pawnio.eu/) (лицензия модулей в `assets/PawnIO.Modules.COPYING`).

## Лицензия
MIT — см. [LICENSE](LICENSE).
