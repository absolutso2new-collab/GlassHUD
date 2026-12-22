use serde::Deserialize;
use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(try_from = "String")]
pub struct Rgba {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Rgba {
    pub fn parse(s: &str) -> Option<Rgba> {
        let h = s.trim().trim_start_matches('#');
        let v = |i: usize| -> Option<f32> { Some(u8::from_str_radix(h.get(i..i + 2)?, 16).ok()? as f32 / 255.0) };
        match h.len() {
            6 => Some(Rgba { r: v(0)?, g: v(2)?, b: v(4)?, a: 1.0 }),
            8 => Some(Rgba { r: v(0)?, g: v(2)?, b: v(4)?, a: v(6)? }),
            _ => None,
        }
    }

    pub fn to_hex(self) -> String {
        let c = |x: f32| (x.clamp(0.0, 1.0) * 255.0).round() as u32;
        format!("#{:02X}{:02X}{:02X}{:02X}", c(self.r), c(self.g), c(self.b), c(self.a))
    }

    pub fn to_hex_rgb(self) -> String {
        let c = |x: f32| (x.clamp(0.0, 1.0) * 255.0).round() as u32;
        format!("#{:02X}{:02X}{:02X}", c(self.r), c(self.g), c(self.b))
    }

    pub fn alpha(self, a: f32) -> Rgba {
        Rgba { a: self.a * a, ..self }
    }

    pub fn abgr(self) -> u32 {
        let c = |x: f32| (x.clamp(0.0, 1.0) * 255.0).round() as u32;
        (c(self.a) << 24) | (c(self.b) << 16) | (c(self.g) << 8) | c(self.r)
    }

    const fn hex(v: u32) -> Rgba {
        Rgba {
            r: ((v >> 24) & 0xff) as f32 / 255.0,
            g: ((v >> 16) & 0xff) as f32 / 255.0,
            b: ((v >> 8) & 0xff) as f32 / 255.0,
            a: (v & 0xff) as f32 / 255.0,
        }
    }
}

impl TryFrom<String> for Rgba {
    type Error = String;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        Rgba::parse(&s).ok_or_else(|| format!("неверный цвет \"{s}\", нужен формат #RRGGBB или #RRGGBBAA"))
    }
}

fn de_opt_rgba<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Rgba>, D::Error> {
    let opt = Option::<String>::deserialize(d)?;
    match opt {
        None => Ok(None),
        Some(s) if s.trim().is_empty() => Ok(None),
        Some(s) => Rgba::parse(&s)
            .map(Some)
            .ok_or_else(|| serde::de::Error::custom(format!("неверный цвет \"{s}\", нужен формат #RRGGBB или #RRGGBBAA"))),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Layout {
    Compact,
    Vertical,
    Horizontal,
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Anchor {
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GlassStyle {
    Acrylic,
    Blur,
    Clear,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct Glass {
    pub style: GlassStyle,
    pub border: bool,
    pub highlight: bool,
}

impl Default for Glass {
    fn default() -> Self {
        Glass { style: GlassStyle::Clear, border: false, highlight: false }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct Colors {
    pub tint: Rgba,
    pub text: Rgba,
    pub label: Rgba,
    pub unit: Rgba,
    pub accent: Rgba,
    pub accent2: Rgba,
    pub border: Rgba,
    pub warn: Rgba,
    pub crit: Rgba,
    pub graph: Rgba,
    #[serde(default, deserialize_with = "de_opt_rgba")]
    pub fps: Option<Rgba>,
    #[serde(default, deserialize_with = "de_opt_rgba")]
    pub cpu: Option<Rgba>,
    #[serde(default, deserialize_with = "de_opt_rgba")]
    pub gpu: Option<Rgba>,
    #[serde(default, deserialize_with = "de_opt_rgba")]
    pub ram: Option<Rgba>,
    #[serde(default, deserialize_with = "de_opt_rgba")]
    pub mouse: Option<Rgba>,
}

impl Default for Colors {
    fn default() -> Self {
        Colors {
            tint: Rgba::hex(0x0000000F),
            text: Rgba::hex(0xF5F5F7FF),
            label: Rgba::hex(0xFFFFFFCC),
            unit: Rgba::hex(0xFFFFFFB3),
            accent: Rgba::hex(0xFF2E3FFF),
            accent2: Rgba::hex(0xFF8A3DFF),
            border: Rgba::hex(0xFFFFFF66),
            warn: Rgba::hex(0xFFD60AFF),
            crit: Rgba::hex(0xFF453AFF),
            graph: Rgba::hex(0xFF3B47FF),
            fps: None,
            cpu: None,
            gpu: None,
            ram: None,
            mouse: None,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct AutoColors {
    pub fps: bool,
    pub cpu: bool,
    pub gpu: bool,
    pub ram: bool,
    pub mouse: bool,
}

impl Default for AutoColors {
    fn default() -> Self {
        AutoColors { fps: true, cpu: true, gpu: true, ram: true, mouse: true }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct Config {
    pub x: i32,
    pub y: i32,
    pub scale: f32,
    pub interval_ms: u32,
    pub layout: Layout,
    pub font: String,
    pub font_size: f32,
    pub padding: f32,
    pub radius: f32,
    pub opacity: f32,
    pub text_shadow: bool,
    pub only_in_games: bool,
    pub anchor: Anchor,
    pub games: Vec<String>,
    pub not_games: Vec<String>,
    pub debug: bool,
    #[serde(skip)]
    pub warnings: Vec<String>,
    pub fps_tiers: [f32; 3],
    pub vendor_colors: bool,
    pub games_windowed: bool,
    pub hero_fps: bool,
    pub card_opacity: f32,
    pub frametime_graph: bool,
    pub graph_height: f32,
    pub items: Vec<String>,
    pub hotkey_toggle: String,
    pub hotkey_move: String,
    pub glass: Glass,
    pub colors: Colors,
    pub auto_colors: AutoColors,
    pub thresholds: HashMap<String, [f32; 2]>,
    pub labels: HashMap<String, String>,
}

/// Вычисляет итоговый цвет заголовка группы (0=FPS, 1=CPU, 2=GPU, 3=RAM, 4=MOUSE).
pub fn resolve_group_color(cfg: &Config, idx: usize) -> Rgba {
    let pal = crate::vendor::palette();
    let vendor_col = if idx == 1 { pal.cpu } else { pal.gpu };
    let (auto_on, custom) = match idx {
        0 => (cfg.auto_colors.fps, cfg.colors.fps),
        1 => (cfg.auto_colors.cpu, cfg.colors.cpu),
        2 => (cfg.auto_colors.gpu, cfg.colors.gpu),
        3 => (cfg.auto_colors.ram, cfg.colors.ram),
        _ => (cfg.auto_colors.mouse, cfg.colors.mouse),
    };
    if cfg.vendor_colors && auto_on {
        vendor_col
    } else if let Some(c) = custom {
        c
    } else {
        cfg.colors.accent
    }
}

impl Default for Config {
    fn default() -> Self {
        let thresholds = [
            ("cpu_temp", [80.0, 92.0]),
            ("gpu_temp", [78.0, 88.0]),
            ("gpu_hotspot", [95.0, 105.0]),
            ("gpu_mem_temp", [90.0, 100.0]),
            ("cpu_load", [90.0, 98.0]),
            ("mouse_battery", [25.0, 15.0]),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        Config {
            x: 24,
            y: 24,
            scale: 1.0,
            interval_ms: 1000,
            layout: Layout::Compact,
            font: "Segoe UI Variable Display".into(),
            font_size: 13.0,
            padding: 8.0,
            radius: 20.0,
            opacity: 1.0,
            text_shadow: true,
            only_in_games: false,
            anchor: Anchor::Left,
            games: Vec::new(),
            not_games: Vec::new(),
            debug: false,
            warnings: Vec::new(),
            fps_tiers: [30.0, 75.0, 165.0],
            vendor_colors: true,
            games_windowed: false,
            hero_fps: true,
            card_opacity: 0.0,
            frametime_graph: false,
            graph_height: 34.0,
            items: DEFAULT_ITEMS.iter().map(|s| s.to_string()).collect(),
            hotkey_toggle: "Ctrl+Shift+F10".into(),
            hotkey_move: "Ctrl+Shift+F11".into(),
            glass: Glass::default(),
            colors: Colors::default(),
            auto_colors: AutoColors::default(),
            thresholds,
            labels: HashMap::new(),
        }
    }
}

const DEFAULT_ITEMS: &[&str] = &[
    "fps", "frametime", "low1", "-", "cpu_load", "cpu_clock", "cpu_temp", "cpu_power", "-", "gpu_load", "gpu_clock",
    "gpu_temp", "gpu_hotspot", "gpu_power", "vram", "-", "ram", "-", "mouse_battery",
];

pub const ALL_ITEMS: &[(&str, &str, &str, &str)] = &[
    ("fps", "FPS", "", "0000"),
    ("frametime", "Frametime", "ms", "000.0"),
    ("low1", "1% Low", "", "0000"),
    ("cpu_load", "CPU", "%", "100"),
    ("cpu_clock", "CPU Clock", "GHz", "0.00"),
    ("cpu_temp", "CPU Temp", "°C", "000"),
    ("cpu_power", "CPU Power", "W", "000"),
    ("gpu_load", "GPU", "%", "100"),
    ("gpu_clock", "GPU Clock", "MHz", "0000"),
    ("gpu_temp", "GPU Temp", "°C", "000"),
    ("gpu_hotspot", "Hotspot", "°C", "000"),
    ("gpu_mem_temp", "VRAM Temp", "°C", "000"),
    ("gpu_power", "GPU Power", "W", "000"),
    ("gpu_fan", "GPU Fan", "RPM", "0000"),
    ("vram_clock", "VRAM Clock", "MHz", "0000"),
    ("vram", "VRAM", "GB", "00.0/00"),
    ("ram", "RAM", "GB", "00.0"),
    ("mouse_battery", "Mouse", "%", "100"),
];

const DEFAULT_TEXT: &str = r##"# GlassHUD — настройки.
# Файл перечитывается автоматически сразу после сохранения, перезапуск не нужен.
#
# Перемещение: зажми Shift и тяни панель левой кнопкой мыши.
# Размер: Shift + колесо мыши над панелью.

# Положение на экране в пикселях (обновляется само при перетаскивании).
# anchor — от какого края считать x: в правой половине экрана панель сама
# привязывается к правому краю и растёт влево.
x = 24
y = 24
anchor = "left"

# Показывать только в играх: окно на весь экран (или без рамки) и есть кадры.
# При false оверлей виден всегда и его сразу видно после установки.
only_in_games = false
# Считать игрой и обычное окно (не на весь экран), если оно выдаёт кадры
games_windowed = false
# Свои списки: что всегда считать игрой и что никогда (имена exe без пути)
games = []
not_games = []
# Отладка: писать logs\debug.txt в папке настроек (активное окно, источники кадров)
debug = false

# Цвета по производителю железа: CPU Intel — голубой, AMD — красный;
# GPU AMD — красный, NVIDIA — зелёный, Intel — голубой. FPS и RAM — в цвет видеокарты.
vendor_colors = true

# Цвет FPS: до 1-го числа — красный, до 2-го — жёлтый, до 3-го — зелёный, выше — голубой
fps_tiers = [30, 75, 165]

# Масштаб всего оверлея (0.5 – 3.0)
scale = 1.0

# Как часто обновлять данные, мс. Больше — меньше нагрузка (250 – 5000).
interval_ms = 1000

# "compact" — по строке на компонент (как в оверлеях Radeon/GeForce),
# "vertical" — столбиком с подписями, "horizontal" — всё в одну строку
layout = "compact"

font = "Segoe UI Variable Display"
font_size = 13
padding = 8
radius = 20

# Прозрачность всего окна вместе с текстом (0.1 – 1.0)
opacity = 1.0
# Тёмная обводка у текста, чтобы читалось на любом фоне
text_shadow = true

# Крупный FPS сверху (в макете "vertical")
hero_fps = true
# Насколько заметны карточки-секции в макете "vertical" при подложке Blur/Acrylic (0 — не видно)
card_opacity = 0.0

# График времени кадра
frametime_graph = false
graph_height = 34

# Что показывать и в каком порядке. "-" — начать новую карточку.
# Доступно: fps, frametime, low1,
#           cpu_load, cpu_clock, cpu_temp, cpu_power,
#           gpu_load, gpu_clock, gpu_temp, gpu_hotspot, gpu_mem_temp, gpu_power, gpu_fan, vram_clock,
#           vram (занято / всего видеопамяти),
#           ram,
#           mouse_battery (заряд беспроводной мыши)
items = ["fps", "frametime", "low1", "-",
         "cpu_load", "cpu_clock", "cpu_temp", "cpu_power", "-",
         "gpu_load", "gpu_clock", "gpu_temp", "gpu_hotspot", "gpu_power", "vram", "-",
         "ram", "-",
         "mouse_battery"]

# Горячие клавиши: показать/скрыть и закрепить режим перемещения
hotkey_toggle = "Ctrl+Shift+F10"
hotkey_move = "Ctrl+Shift+F11"

[glass]
# "clear" — без подложки, только текст (меньше всего нагрузки),
# "blur" — размытие под панелью, "acrylic" — матовое стекло
style = "clear"
border = false
highlight = false

[colors]
# "#RRGGBB" или "#RRGGBBAA" (AA — непрозрачность)
# accent, accent2 и graph работают, только если vendor_colors = false
tint    = "#0000000F"
text    = "#F5F5F7FF"
label   = "#FFFFFFCC"
unit    = "#FFFFFFB3"
accent  = "#FF2E3FFF"
accent2 = "#FF8A3DFF"
border  = "#FFFFFF66"
warn    = "#FFD60AFF"
crit    = "#FF453AFF"
graph   = "#FF3B47FF"
# Свои цвета заголовков (работают, когда выключен автоцвет для этой строки):
# fps   = "#FF2E3FFF"
# cpu   = "#2FB4FFFF"
# gpu   = "#76D11AFF"
# ram   = "#FFD60AFF"
# mouse = "#F5F5F7FF"

[auto_colors]
# Автоматический цвет производителя железа (AMD / NVIDIA / Intel) для каждой строки:
fps   = true
cpu   = true
gpu   = true
ram   = true
mouse = true

[thresholds]
# [жёлтый, красный]: значение от первого числа — жёлтое, от второго — красное. Цвет FPS задаётся в fps_tiers.
cpu_temp     = [80, 92]
gpu_temp     = [78, 88]
gpu_hotspot  = [95, 105]
gpu_mem_temp  = [90, 100]
cpu_load      = [90, 98]
mouse_battery = [25, 15]

[labels]
# Свои подписи вместо стандартных. Названия строк в compact: group_fps, group_cpu, group_gpu, group_ram, group_mouse.
# Например:
# group_gpu = "RX 7600"
# cpu_temp = "ЦП"
# gpu_hotspot = "Хотспот"
"##;

pub fn dir() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    base.join("GlassHUD")
}

pub fn path() -> PathBuf {
    dir().join("config.toml")
}

struct ConfigLock {
    h: Option<windows::Win32::Foundation::HANDLE>,
    owned: bool,
}

impl ConfigLock {
    fn acquire() -> ConfigLock {
        use windows::core::w;
        use windows::Win32::Foundation::{WAIT_ABANDONED, WAIT_OBJECT_0};
        use windows::Win32::Security::{
            InitializeSecurityDescriptor, SetSecurityDescriptorDacl, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
            SECURITY_DESCRIPTOR,
        };
        use windows::Win32::System::Threading::{CreateMutexW, WaitForSingleObject};
        unsafe {
            let mut sd = SECURITY_DESCRIPTOR::default();
            let psd = PSECURITY_DESCRIPTOR(&mut sd as *mut _ as *mut _);
            let sa = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: psd.0,
                bInheritHandle: false.into(),
            };
            let sa_opt = (InitializeSecurityDescriptor(psd, 1).is_ok()
                && SetSecurityDescriptorDacl(psd, true, None, false).is_ok())
            .then_some(&sa as *const _);
            let mut owned = false;
            let h = CreateMutexW(sa_opt, false, w!("Local\\GlassHUD.ConfigLock"))
                .or_else(|_| {
                    windows::Win32::System::Threading::OpenMutexW(
                        windows::Win32::System::Threading::SYNCHRONIZATION_SYNCHRONIZE,
                        false,
                        w!("Local\\GlassHUD.ConfigLock"),
                    )
                })
                .ok()
                .inspect(|&h| {
                    let r = WaitForSingleObject(h, 2000);
                    owned = r == WAIT_OBJECT_0 || r == WAIT_ABANDONED;
                });
            ConfigLock { h, owned }
        }
    }
}

impl Drop for ConfigLock {
    fn drop(&mut self) {
        if let Some(h) = self.h.take() {
            unsafe {
                if self.owned {
                    let _ = windows::Win32::System::Threading::ReleaseMutex(h);
                }
                let _ = windows::Win32::Foundation::CloseHandle(h);
            }
        }
    }
}

fn clean_f32(v: f32, def: f32, lo: f32, hi: f32) -> f32 {
    if v.is_finite() { v.clamp(lo, hi) } else { def }
}

pub fn load() -> Result<Config, String> {
    let _lock = ConfigLock::acquire();
    let p = path();
    if !p.exists() {
        let _ = std::fs::create_dir_all(dir());
        let _ = std::fs::write(&p, DEFAULT_TEXT);
    }
    let text = std::fs::read_to_string(&p).map_err(|e| e.to_string())?;
    let mut c: Config = toml::from_str(&text).map_err(|e| e.message().to_string())?;
    c.x = c.x.clamp(-32768, 32768);
    c.y = c.y.clamp(-32768, 32768);
    c.scale = clean_f32(c.scale, 1.0, 0.5, 3.0);
    c.interval_ms = c.interval_ms.clamp(250, 5000);
    c.opacity = clean_f32(c.opacity, 1.0, 0.1, 1.0);
    c.font_size = clean_f32(c.font_size, 13.0, 6.0, 48.0);
    c.padding = clean_f32(c.padding, 8.0, 0.0, 64.0);
    c.radius = clean_f32(c.radius, 20.0, 0.0, 64.0);
    c.graph_height = clean_f32(c.graph_height, 34.0, 10.0, 200.0);
    c.card_opacity = clean_f32(c.card_opacity, 0.035, 0.0, 1.0);
    if !c.fps_tiers.iter().all(|v| v.is_finite() && *v >= 0.0) {
        c.fps_tiers = [30.0, 75.0, 165.0];
    } else {
        c.fps_tiers.sort_by(|a, b| a.total_cmp(b));
    }
    let unknown: Vec<String> =
        c.items.iter().filter(|k| *k != "-" && !ALL_ITEMS.iter().any(|i| i.0 == *k)).cloned().collect();
    if !unknown.is_empty() {
        c.warnings.push(format!("Неизвестные показатели в items: {}", unknown.join(", ")));
    }
    c.items.retain(|k| k == "-" || ALL_ITEMS.iter().any(|i| i.0 == k));
    c.items.truncate(64);
    for v in c.labels.values_mut() {
        if v.chars().count() > 64 {
            *v = v.chars().take(64).collect();
        }
    }
    c.thresholds.retain(|_, v| v[0].is_finite() && v[1].is_finite());
    for (name, hk) in [("hotkey_toggle", &c.hotkey_toggle), ("hotkey_move", &c.hotkey_move)] {
        if !hk.trim().is_empty() && !hotkey_ok(hk) {
            c.warnings.push(format!("Не понял сочетание клавиш {name} = \"{hk}\""));
        }
    }
    Ok(c)
}

fn hotkey_ok(s: &str) -> bool {
    let mut mods = false;
    let mut key_alnum = false;
    let mut key_special = false;
    for p in s.split('+').map(|p| p.trim().to_ascii_lowercase()) {
        match p.as_str() {
            "ctrl" | "control" | "shift" | "alt" | "win" => mods = true,
            "insert" | "ins" | "delete" | "del" | "home" | "end" | "pageup" | "pgup" | "pagedown" | "pgdn" | "pause"
            | "scrolllock" => key_special = true,
            k if k.len() == 1 && k.chars().all(|c| c.is_ascii_alphanumeric()) => key_alnum = true,
            k if k.len() > 1 && k.starts_with('f') && k[1..].parse::<u32>().is_ok_and(|n| (1..=24).contains(&n)) => {
                key_special = true
            }
            _ => return false,
        }
    }
    key_special || (key_alnum && mods)
}

fn write_atomic(p: &std::path::Path, body: &str) {
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH};
    let _ = std::fs::create_dir_all(dir());
    let tmp = p.with_extension(format!("toml.{}.tmp", std::process::id()));
    if std::fs::write(&tmp, body).is_ok() {
        let src = crate::util::wide(&tmp.to_string_lossy());
        let dst = crate::util::wide(&p.to_string_lossy());
        for attempt in 0..3 {
            let ok = unsafe {
                MoveFileExW(
                    PCWSTR(src.as_ptr()),
                    PCWSTR(dst.as_ptr()),
                    MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
                )
                .is_ok()
            };
            if ok {
                return;
            }
            if attempt < 2 {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
        let _ = std::fs::remove_file(&tmp);
    }
}

pub fn set_values(pairs: &[(&str, String)]) {
    let _lock = ConfigLock::acquire();
    let p = path();
    let text = std::fs::read_to_string(&p).unwrap_or_else(|_| DEFAULT_TEXT.to_string());
    let mut lines: Vec<String> = text.lines().map(|l| l.to_string()).collect();
    for (key, value) in pairs {
        set_one(&mut lines, key, value);
    }
    let body = lines.join("\r\n") + "\r\n";
    if body == text {
        return;
    }
    write_atomic(&p, &body);
}

/// Атомарно сбрасывает config.toml к значениям по умолчанию, сохраняя позицию окна.
pub fn reset_keep_pos() {
    let _lock = ConfigLock::acquire();
    let p = path();
    let old = std::fs::read_to_string(&p)
        .ok()
        .and_then(|t| toml::from_str::<Config>(&t).ok())
        .unwrap_or_default();
    let anchor = match old.anchor {
        Anchor::Left => "\"left\"",
        Anchor::Right => "\"right\"",
    };
    let mut lines: Vec<String> = DEFAULT_TEXT.lines().map(|l| l.to_string()).collect();
    set_one(&mut lines, "x", &old.x.to_string());
    set_one(&mut lines, "y", &old.y.to_string());
    set_one(&mut lines, "anchor", anchor);
    let body = lines.join("\r\n") + "\r\n";
    write_atomic(&p, &body);
}

fn strip_comment(line: &str) -> &str {
    let mut quote: u8 = 0;
    let mut esc = false;
    for (i, b) in line.bytes().enumerate() {
        if quote == b'"' {
            if esc {
                esc = false;
            } else if b == b'\\' {
                esc = true;
            } else if b == b'"' {
                quote = 0;
            }
        } else if quote == b'\'' {
            if b == b'\'' {
                quote = 0;
            }
        } else if b == b'"' || b == b'\'' {
            quote = b;
        } else if b == b'#' {
            return &line[..i];
        }
    }
    line
}

fn set_one(lines: &mut Vec<String>, key: &str, value: &str) {
    let (section, name) = key.split_once('.').unwrap_or(("", key));
    let mut cur = String::new();
    let mut header: Option<usize> = None;
    let mut first_section: Option<usize> = None;
    let mut last: Option<usize> = None;
    let mut in_array = false;
    let mut i = 0;
    while i < lines.len() {
        let t = lines[i].trim_start().to_string();
        let code = strip_comment(&t).trim();
        if in_array {
            if code.contains(']') {
                in_array = false;
            }
            if cur == section && !t.is_empty() {
                last = Some(i);
            }
            i += 1;
            continue;
        }
        if code.starts_with('[') && code.ends_with(']') && !code.contains('=') {
            if first_section.is_none() {
                first_section = Some(i);
            }
            cur = code.trim_matches(|c| c == '[' || c == ']').trim().to_string();
            if cur == section {
                header = Some(i);
            }
        } else if cur == section && !t.starts_with('#') {
            if let Some(rest) = t.strip_prefix(name) {
                let rest = rest.trim_start();
                if let Some(val) = rest.strip_prefix('=') {
                    let val = val.trim_start();
                    let val_code = strip_comment(val);
                    let multi = val_code.starts_with('[') && !val_code.contains(']');
                    lines[i] = format!("{name} = {value}");
                    if multi {
                        while i + 1 < lines.len() {
                            let done = strip_comment(&lines[i + 1]).contains(']');
                            lines.remove(i + 1);
                            if done {
                                break;
                            }
                        }
                    }
                    return;
                }
            }
            if let Some((_, val)) = code.split_once('=') {
                let v = val.trim_start();
                if v.starts_with('[') && !v.contains(']') {
                    in_array = true;
                }
            }
        }
        if cur == section && !t.is_empty() {
            last = Some(i);
        }
        i += 1;
    }
    let line = format!("{name} = {value}");
    if section.is_empty() {
        let pos = last.map_or_else(|| first_section.unwrap_or(0), |l| l + 1);
        lines.insert(pos, line);
    } else if header.is_some() {
        lines.insert(last.or(header).map_or(lines.len(), |l| l + 1), line);
    } else {
        lines.push(String::new());
        lines.push(format!("[{section}]"));
        lines.push(line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_colors() {
        assert!(Rgba::parse("#FF00AA").is_some());
        assert!(Rgba::parse("#FF00AA80").is_some());
        assert!(Rgba::parse("invalid").is_none());
    }

    #[test]
    fn validate_hotkeys() {
        assert!(hotkey_ok("Ctrl+Shift+F10"));
        assert!(hotkey_ok("Alt+F1"));
        assert!(hotkey_ok("F10"));
        assert!(hotkey_ok("Ctrl+W"));
        assert!(!hotkey_ok("W"));
        assert!(!hotkey_ok("Ctrl+Shift"));
        assert!(!hotkey_ok("Ctrl+F25"));
    }

    #[test]
    fn sanitize_non_finite_floats() {
        assert_eq!(clean_f32(f32::NAN, 1.0, 0.5, 3.0), 1.0);
        assert_eq!(clean_f32(f32::INFINITY, 1.0, 0.5, 3.0), 1.0);
        assert_eq!(clean_f32(5.0, 1.0, 0.5, 3.0), 3.0);
        assert_eq!(clean_f32(0.1, 1.0, 0.5, 3.0), 0.5);
    }

    #[test]
    fn set_one_multiline_with_comment() {
        let mut lines = vec![
            r#"items = ["fps", # [comment]"#.to_string(),
            r#"  "ram"]"#.to_string(),
            "scale = 1.0".to_string(),
        ];
        set_one(&mut lines, "items", r#"["fps"]"#);
        assert_eq!(lines, vec![r#"items = ["fps"]"#, "scale = 1.0"]);
    }

    #[test]
    fn parse_optional_group_colors_toml() {
        let ok: Config = toml::from_str(
            r##"
            [colors]
            fps = ""
            cpu = "#2FB4FF"
            mouse = "#76D11A80"
        "##,
        )
        .expect("valid optional group colors");
        assert_eq!(ok.colors.fps, None);
        assert_eq!(ok.colors.cpu, Rgba::parse("#2FB4FF"));
        assert_eq!(ok.colors.mouse, Rgba::parse("#76D11A80"));
        assert_eq!(ok.colors.gpu, None);

        let bad = toml::from_str::<Config>(
            r##"
            [colors]
            gpu = "not-a-color"
        "##,
        );
        assert!(bad.is_err());
    }

    #[test]
    fn resolve_group_colors_respects_vendor_and_custom() {
        let pal = crate::vendor::palette();
        let mut cfg = Config::default();
        cfg.vendor_colors = true;
        assert_eq!(resolve_group_color(&cfg, 0), pal.gpu);
        assert_eq!(resolve_group_color(&cfg, 1), pal.cpu);
        assert_eq!(resolve_group_color(&cfg, 4), pal.gpu);

        // Выключаем авто для mouse и задаём свой цвет при включённом vendor_colors
        let custom_mouse = Rgba::parse("#123456").unwrap();
        cfg.auto_colors.mouse = false;
        cfg.colors.mouse = Some(custom_mouse);
        assert_eq!(resolve_group_color(&cfg, 4), custom_mouse);
        assert_eq!(resolve_group_color(&cfg, 0), pal.gpu);

        // При выключенном vendor_colors берётся свой цвет или общий accent
        cfg.vendor_colors = false;
        assert_eq!(resolve_group_color(&cfg, 4), custom_mouse);
        assert_eq!(resolve_group_color(&cfg, 0), cfg.colors.accent);
    }
}
