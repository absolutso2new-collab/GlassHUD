use std::cell::RefCell;
use std::ffi::c_void;

use windows::core::{s, w, BOOL, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dwm::{DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMWINDOWATTRIBUTE};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{GetStockObject, InvalidateRect, ValidateRect, BLACK_BRUSH, HBRUSH};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Controls::Dialogs::{ChooseColorW, CC_FULLOPEN, CC_RGBINIT, CHOOSECOLORW};
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_CONTROL, VK_LWIN, VK_MENU,
    VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::config::{self, Config, GlassStyle, Layout, Rgba};
use crate::{autostart, util, vendor};

const CLASS: PCWSTR = w!("GlassHUD.Settings");
const WM_MOUSELEAVE_: u32 = 0x02A3;
const TIMER_SLIDER: usize = 1;
const TIMER_RESET: usize = 2;

const ITEM_KEYS: [&str; 18] = [
    "fps", "frametime", "low1", "cpu_load", "cpu_clock", "cpu_temp", "cpu_power", "gpu_load", "gpu_clock", "gpu_temp",
    "gpu_hotspot", "gpu_mem_temp", "gpu_power", "gpu_fan", "vram_clock", "vram", "ram", "mouse_battery",
];

const GROUPS: [(&str, &[(usize, &str)]); 5] = [
    ("Кадры", &[(0, "FPS"), (1, "Время кадра"), (2, "1% Low")]),
    ("Процессор", &[(3, "Загрузка"), (4, "Частота"), (5, "Температура"), (6, "Мощность")]),
    (
        "Видеокарта",
        &[
            (7, "Загрузка"),
            (8, "Частота"),
            (9, "Температура"),
            (10, "Хотспот"),
            (11, "Температура памяти"),
            (12, "Мощность"),
            (13, "Вентилятор"),
            (14, "Частота памяти"),
            (15, "Видеопамять"),
        ],
    ),
    ("Память", &[(16, "Оперативная память")]),
    ("Периферия", &[(17, "Заряд мыши")]),
];

const PAGES: [(&str, &str, u16); 5] = [
    ("Показатели", "Что выводить в оверлее", 0xE9D9),
    ("Внешний вид", "Макет, размер и подложка", 0xE7F4),
    ("Цвета", "Заголовки, автоцвет железа и текст", 0xE790),
    ("Поведение", "Когда показывать оверлей", 0xE713),
    ("Управление", "Горячие клавиши и мышь", 0xE765),
];

const GROUP_COLOR_INFO: [(&str, &str, &str, &str); 5] = [
    ("FPS", "Кадры", "colors.fps", "auto_colors.fps"),
    ("CPU", "Процессор", "colors.cpu", "auto_colors.cpu"),
    ("GPU", "Видеокарта", "colors.gpu", "auto_colors.gpu"),
    ("RAM", "Память", "colors.ram", "auto_colors.ram"),
    ("MOUSE", "Мышь", "colors.mouse", "auto_colors.mouse"),
];

const LAYOUTS: [(&str, &str); 3] = [("compact", "Компактный"), ("vertical", "Столбиком"), ("horizontal", "В строку")];
const GLASS_STYLES: [(&str, &str); 3] = [("clear", "Без фона"), ("blur", "Размытие"), ("acrylic", "Акрил")];

const SLIDERS: [(&str, &str, i32, i32); 4] = [
    ("Масштаб", "Размер всего оверлея", 10, 60),
    ("Непрозрачность", "Вместе с текстом", 10, 100),
    ("Размер шрифта", "Базовый кегль", 8, 24),
    ("Обновление", "Реже — меньше нагрузка", 1, 20),
];

const TOGGLES: [(&str, &str, &str); 7] = [
    ("only_in_games", "Только в играх", "Вне полноэкранных игр оверлей скрыт, датчики не опрашиваются"),
    ("games_windowed", "Оконные игры", "Считать игрой и обычное окно, если оно постоянно рисует кадры"),
    ("text_shadow", "Обводка текста", "Тёмный контур, чтобы цифры читались на светлом фоне"),
    ("frametime_graph", "График времени кадра", "Мини-график времени кадра"),
    ("hero_fps", "Крупный FPS", "Для макета «Столбиком»"),
    ("vendor_colors", "Цвета производителя", "AMD — красный, NVIDIA — зелёный, Intel — голубой"),
    ("", "Запуск с Windows", "Стартовать при входе в систему"),
];
const T_VENDOR: usize = 5;
const T_AUTOSTART: usize = 6;

const COLOR_NAMES: [&str; 3] = ["Акцент", "Текст", "Подписи"];
const COLOR_KEYS: [&str; 3] = ["colors.accent", "colors.text", "colors.label"];
const HOTKEYS: [(&str, &str, &str); 2] = [
    ("hotkey_toggle", "Показать или скрыть", "Работает в любой программе"),
    ("hotkey_move", "Режим перемещения", "Панель можно тянуть без Shift"),
];

const WIDTH: f32 = 780.0;
const HEIGHT: f32 = 584.0;
const SIDE: f32 = 212.0;
const CX: f32 = SIDE + 36.0;
const CR: f32 = WIDTH - 36.0;
const CTOP: f32 = 100.0;

const WHITE: Rgba = Rgba { r: 1.0, g: 1.0, b: 1.0, a: 1.0 };
const BLACK: Rgba = Rgba { r: 0.0, g: 0.0, b: 0.0, a: 1.0 };
const TEXT: Rgba = Rgba { r: 0.94, g: 0.94, b: 0.96, a: 1.0 };
const SUB: Rgba = Rgba { r: 1.0, g: 1.0, b: 1.0, a: 0.52 };
const FAINT: Rgba = Rgba { r: 1.0, g: 1.0, b: 1.0, a: 0.34 };
const HAIR: Rgba = Rgba { r: 1.0, g: 1.0, b: 1.0, a: 0.07 };

#[derive(Clone, Copy, PartialEq, Debug)]
enum W {
    Nav(usize),
    Item(usize),
    Layout(usize),
    Glass(usize),
    Slider(usize),
    Toggle(usize),
    Color(usize),
    GroupColor(usize),
    GroupAuto(usize),
    Hotkey(usize),
    OpenCfg,
    Reset,
}

struct Hit {
    w: W,
    r: D2D_RECT_F,
}

struct Model {
    items: [bool; 18],
    layout: usize,
    glass: usize,
    sliders: [i32; 4],
    toggles: [bool; 7],
    colors: [Rgba; 3],
    group_colors: [Option<Rgba>; 5],
    group_auto: [bool; 5],
    hotkeys: [String; 2],
}

struct Fonts {
    brand: IDWriteTextFormat,
    title: IDWriteTextFormat,
    sub: IDWriteTextFormat,
    nav: IDWriteTextFormat,
    caption: IDWriteTextFormat,
    label: IDWriteTextFormat,
    desc: IDWriteTextFormat,
    value: IDWriteTextFormat,
    center: IDWriteTextFormat,
    kbd: IDWriteTextFormat,
    icon: IDWriteTextFormat,
}

struct Ui {
    hwnd: HWND,
    factory: ID2D1Factory,
    dw: IDWriteFactory,
    fonts: Fonts,
    rt: Option<ID2D1HwndRenderTarget>,
    brush: Option<ID2D1SolidColorBrush>,
    m: Model,
    page: usize,
    hits: Vec<Hit>,
    hover: Option<W>,
    press: Option<W>,
    drag: Option<usize>,
    dirty_slider: Option<usize>,
    capture: Option<usize>,
    capture_hint: bool,
    reset_armed: bool,
    custom: [COLORREF; 16],
    tracking: bool,
    veil: f32,
}

enum Deferred {
    Pick(usize),
    PickGroup(usize),
    Autostart(bool),
}

thread_local! {
    static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
}

fn with_ui<R>(f: impl FnOnce(&mut Ui) -> R) -> Option<R> {
    UI.with(|u| u.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(f)))
}

fn rect(l: f32, t: f32, r: f32, b: f32) -> D2D_RECT_F {
    D2D_RECT_F { left: l, top: t, right: r, bottom: b }
}

fn inside(r: &D2D_RECT_F, x: f32, y: f32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

fn pt(x: f32, y: f32) -> windows_numerics::Vector2 {
    windows_numerics::Vector2 { X: x, Y: y }
}

fn col(c: Rgba) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r: c.r, g: c.g, b: c.b, a: c.a }
}

fn wtext(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

fn to_ref(c: Rgba) -> COLORREF {
    let b = |x: f32| (x.clamp(0.0, 1.0) * 255.0).round() as u32;
    COLORREF(b(c.r) | (b(c.g) << 8) | (b(c.b) << 16))
}

fn from_ref(c: COLORREF, alpha: f32) -> Rgba {
    Rgba { r: (c.0 & 0xFF) as f32 / 255.0, g: ((c.0 >> 8) & 0xFF) as f32 / 255.0, b: ((c.0 >> 16) & 0xFF) as f32 / 255.0, a: alpha }
}

fn value_label(i: usize, v: i32) -> String {
    match i {
        0 => format!("{}%", v * 5),
        1 => format!("{v}%"),
        2 => format!("{v} pt"),
        _ => {
            let s = format!("{:.2}", v as f32 * 0.25);
            let s = s.trim_end_matches('0').trim_end_matches('.').replace('.', ",");
            format!("{s} с")
        }
    }
}

fn load_model() -> Model {
    let c: Config = config::load().unwrap_or_default();
    let clampi = |i: usize, v: i32| v.clamp(SLIDERS[i].2, SLIDERS[i].3);
    Model {
        items: ITEM_KEYS.map(|k| c.items.iter().any(|x| x == k)),
        layout: match c.layout {
            Layout::Compact => 0,
            Layout::Vertical => 1,
            Layout::Horizontal => 2,
        },
        glass: match c.glass.style {
            GlassStyle::Clear => 0,
            GlassStyle::Blur => 1,
            GlassStyle::Acrylic => 2,
        },
        sliders: [
            clampi(0, (c.scale * 20.0).round() as i32),
            clampi(1, (c.opacity * 100.0).round() as i32),
            clampi(2, c.font_size.round() as i32),
            clampi(3, (c.interval_ms as f32 / 250.0).round() as i32),
        ],
        toggles: [
            c.only_in_games,
            c.games_windowed,
            c.text_shadow,
            c.frametime_graph,
            c.hero_fps,
            c.vendor_colors,
            autostart::is_enabled(),
        ],
        colors: [c.colors.accent, c.colors.text, c.colors.label],
        group_colors: [c.colors.fps, c.colors.cpu, c.colors.gpu, c.colors.ram, c.colors.mouse],
        group_auto: [c.auto_colors.fps, c.auto_colors.cpu, c.auto_colors.gpu, c.auto_colors.ram, c.auto_colors.mouse],
        hotkeys: [c.hotkey_toggle.clone(), c.hotkey_move.clone()],
    }
}

fn write_items(m: &Model) {
    let mut groups: [Vec<&str>; 5] = Default::default();
    for (i, key) in ITEM_KEYS.iter().enumerate() {
        if !m.items[i] {
            continue;
        }
        let g = if matches!(*key, "fps" | "frametime" | "low1") {
            0
        } else if key.starts_with("cpu") {
            1
        } else if *key == "ram" {
            3
        } else if *key == "mouse_battery" {
            4
        } else {
            2
        };
        groups[g].push(key);
    }
    let parts: Vec<String> = groups
        .iter()
        .filter(|g| !g.is_empty())
        .map(|g| g.iter().map(|k| quote(k)).collect::<Vec<_>>().join(", "))
        .collect();
    let all = parts.join(", \"-\", ");
    config::set_values(&[("items", format!("[{all}]"))]);
}

fn write_slider(i: usize, v: i32) {
    let pair = match i {
        0 => ("scale", format!("{:.2}", v as f32 / 20.0)),
        1 => ("opacity", format!("{:.2}", v as f32 / 100.0)),
        2 => ("font_size", v.to_string()),
        _ => ("interval_ms", (v * 250).to_string()),
    };
    config::set_values(&[pair]);
}

fn hotkey_name(vk: u32) -> Option<String> {
    let s = match vk {
        0x70..=0x87 => return Some(format!("F{}", vk - 0x6F)),
        0x30..=0x39 | 0x41..=0x5A => return Some((vk as u8 as char).to_string()),
        0x2D => "Insert",
        0x2E => "Delete",
        0x24 => "Home",
        0x23 => "End",
        0x21 => "PageUp",
        0x22 => "PageDown",
        0x13 => "Pause",
        0x91 => "ScrollLock",
        _ => return None,
    };
    Some(s.to_string())
}

fn down(vk: u16) -> bool {
    unsafe { GetKeyState(vk as i32) < 0 }
}

#[repr(C)]
struct AccentPolicy {
    state: i32,
    flags: i32,
    color: u32,
    anim: i32,
}

#[repr(C)]
struct CompositionData {
    attrib: i32,
    data: *mut c_void,
    size: usize,
}

type SetWca = unsafe extern "system" fn(HWND, *mut CompositionData) -> BOOL;

fn legacy_acrylic(hwnd: HWND) -> bool {
    unsafe {
        let Ok(user32) = GetModuleHandleW(w!("user32.dll")) else { return false };
        let Some(f) = GetProcAddress(user32, s!("SetWindowCompositionAttribute")) else { return false };
        let f: SetWca = std::mem::transmute(f);
        let mut policy = AccentPolicy { state: 4, flags: 2, color: 0xB014_1210, anim: 0 };
        let mut data = CompositionData {
            attrib: 19,
            data: &mut policy as *mut _ as *mut c_void,
            size: std::mem::size_of::<AccentPolicy>(),
        };
        f(hwnd, &mut data).as_bool()
    }
}

fn setup_glass(hwnd: HWND) -> f32 {
    unsafe {
        let dark: BOOL = true.into();
        let _ = DwmSetWindowAttribute(hwnd, DWMWINDOWATTRIBUTE(20), &dark as *const _ as *const c_void, 4);
        let margins = MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 };
        let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
        let backdrop: i32 = 3;
        if DwmSetWindowAttribute(hwnd, DWMWINDOWATTRIBUTE(38), &backdrop as *const _ as *const c_void, 4).is_ok() {
            return 0.55;
        }
        if legacy_acrylic(hwnd) {
            return 0.3;
        }
        0.97
    }
}

fn has_font(dw: &IDWriteFactory, name: PCWSTR) -> bool {
    unsafe {
        let mut coll: Option<IDWriteFontCollection> = None;
        if dw.GetSystemFontCollection(&mut coll, false).is_ok() {
            if let Some(c) = coll {
                let mut idx = 0u32;
                let mut exists = BOOL(0);
                if c.FindFamilyName(name, &mut idx, &mut exists).is_ok() && exists.as_bool() {
                    return true;
                }
            }
        }
        false
    }
}

fn icon_family(dw: &IDWriteFactory) -> PCWSTR {
    if has_font(dw, w!("Segoe Fluent Icons")) {
        w!("Segoe Fluent Icons")
    } else {
        w!("Segoe MDL2 Assets")
    }
}

fn make_fonts(dw: &IDWriteFactory) -> Option<Fonts> {
    let icons = icon_family(dw);
    let mk = |family: PCWSTR, size: f32, weight: DWRITE_FONT_WEIGHT, align: DWRITE_TEXT_ALIGNMENT| -> Option<IDWriteTextFormat> {
        unsafe {
            let f = dw
                .CreateTextFormat(family, None, weight, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, w!("ru-ru"))
                .ok()?;
            let _ = f.SetTextAlignment(align);
            let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            Some(f)
        }
    };
    let text = if has_font(dw, w!("Segoe UI Variable Text")) { w!("Segoe UI Variable Text") } else { w!("Segoe UI") };
    let display = if has_font(dw, w!("Segoe UI Variable Display")) { w!("Segoe UI Variable Display") } else { w!("Segoe UI") };
    let lead = DWRITE_TEXT_ALIGNMENT_LEADING;
    let center = DWRITE_TEXT_ALIGNMENT_CENTER;
    Some(Fonts {
        brand: mk(display, 14.5, DWRITE_FONT_WEIGHT_SEMI_BOLD, lead)?,
        title: mk(display, 22.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, lead)?,
        sub: mk(text, 12.5, DWRITE_FONT_WEIGHT_NORMAL, lead)?,
        nav: mk(text, 13.0, DWRITE_FONT_WEIGHT_NORMAL, lead)?,
        caption: mk(text, 12.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, lead)?,
        label: mk(text, 13.0, DWRITE_FONT_WEIGHT_NORMAL, lead)?,
        desc: mk(text, 11.5, DWRITE_FONT_WEIGHT_NORMAL, lead)?,
        value: mk(text, 12.5, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_TRAILING)?,
        center: mk(text, 12.5, DWRITE_FONT_WEIGHT_NORMAL, center)?,
        kbd: mk(text, 11.5, DWRITE_FONT_WEIGHT_SEMI_BOLD, center)?,
        icon: mk(icons, 15.0, DWRITE_FONT_WEIGHT_NORMAL, center)?,
    })
}

impl Ui {
    fn scale(&self) -> f32 {
        unsafe { GetDpiForWindow(self.hwnd) }.max(96) as f32 / 96.0
    }

    fn accent(&self) -> Rgba {
        let c = if self.m.toggles[T_VENDOR] { vendor::palette().gpu } else { self.m.colors[0] };
        Rgba { a: 1.0, ..c }
    }

    fn on_accent(&self) -> Rgba {
        let a = self.accent();
        if 0.2126 * a.r + 0.7152 * a.g + 0.0722 * a.b > 0.62 {
            Rgba { r: 0.07, g: 0.07, b: 0.09, a: 1.0 }
        } else {
            WHITE
        }
    }

    fn effective_group_color(&self, g: usize) -> Rgba {
        if self.m.toggles[T_VENDOR] && self.m.group_auto[g] {
            if g == 1 { vendor::palette().cpu } else { vendor::palette().gpu }
        } else if let Some(c) = self.m.group_colors[g] {
            c
        } else {
            self.m.colors[0]
        }
    }

    fn ensure_rt(&mut self) -> bool {
        if self.rt.is_some() && self.brush.is_some() {
            return true;
        }
        unsafe {
            let mut rc = RECT::default();
            let _ = GetClientRect(self.hwnd, &mut rc);
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                dpiX: 0.0,
                dpiY: 0.0,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            let hp = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                hwnd: self.hwnd,
                pixelSize: D2D_SIZE_U { width: (rc.right - rc.left).max(1) as u32, height: (rc.bottom - rc.top).max(1) as u32 },
                presentOptions: D2D1_PRESENT_OPTIONS_NONE,
            };
            let Ok(rt) = self.factory.CreateHwndRenderTarget(&props, &hp) else { return false };
            let dpi = self.scale() * 96.0;
            rt.SetDpi(dpi, dpi);
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let Ok(brush) = rt.CreateSolidColorBrush(&col(WHITE), None) else { return false };
            self.brush = Some(brush);
            self.rt = Some(rt);
        }
        true
    }

    fn resize(&mut self) {
        if let Some(rt) = self.rt.as_ref() {
            let mut rc = RECT::default();
            unsafe {
                let _ = GetClientRect(self.hwnd, &mut rc);
                let _ = rt.Resize(&D2D_SIZE_U { width: (rc.right - rc.left).max(1) as u32, height: (rc.bottom - rc.top).max(1) as u32 });
            }
        }
    }

    fn fill(&self, r: D2D_RECT_F, rad: f32, c: Rgba) {
        let (Some(rt), Some(b)) = (self.rt.as_ref(), self.brush.as_ref()) else { return };
        unsafe {
            b.SetColor(&col(c));
            if rad > 0.0 {
                rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r, radiusX: rad, radiusY: rad }, b);
            } else {
                rt.FillRectangle(&r, b);
            }
        }
    }

    fn stroke(&self, r: D2D_RECT_F, rad: f32, c: Rgba, width: f32) {
        let (Some(rt), Some(b)) = (self.rt.as_ref(), self.brush.as_ref()) else { return };
        let h = width / 2.0;
        let r = rect(r.left + h, r.top + h, r.right - h, r.bottom - h);
        unsafe {
            b.SetColor(&col(c));
            rt.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r, radiusX: rad, radiusY: rad }, b, width, None);
        }
    }

    fn circle(&self, x: f32, y: f32, rad: f32, c: Rgba) {
        let (Some(rt), Some(b)) = (self.rt.as_ref(), self.brush.as_ref()) else { return };
        unsafe {
            b.SetColor(&col(c));
            rt.FillEllipse(&D2D1_ELLIPSE { point: pt(x, y), radiusX: rad, radiusY: rad }, b);
        }
    }

    fn ring(&self, x: f32, y: f32, rad: f32, c: Rgba, width: f32) {
        let (Some(rt), Some(b)) = (self.rt.as_ref(), self.brush.as_ref()) else { return };
        unsafe {
            b.SetColor(&col(c));
            rt.DrawEllipse(&D2D1_ELLIPSE { point: pt(x, y), radiusX: rad, radiusY: rad }, b, width, None);
        }
    }

    fn hline(&self, l: f32, r: f32, y: f32) {
        self.fill(rect(l, y, r, y + 1.0), 0.0, HAIR);
    }

    fn line(&self, a: (f32, f32), z: (f32, f32), c: Rgba, width: f32) {
        let (Some(rt), Some(b)) = (self.rt.as_ref(), self.brush.as_ref()) else { return };
        unsafe {
            b.SetColor(&col(c));
            rt.DrawLine(pt(a.0, a.1), pt(z.0, z.1), b, width, None);
        }
    }

    fn checkbox(&self, x: f32, cy: f32, checked: bool, hot: bool) {
        let b = rect(x, cy - 8.0, x + 16.0, cy + 8.0);
        if checked {
            let a = self.accent();
            self.fill(b, 4.0, if hot { Rgba { a: 0.88, ..a } } else { a });
            let oa = self.on_accent();
            self.line((x + 3.8, cy + 0.2), (x + 6.8, cy + 3.4), oa, 1.8);
            self.line((x + 6.8, cy + 3.4), (x + 12.2, cy - 3.2), oa, 1.8);
        } else {
            self.fill(b, 4.0, WHITE.alpha(if hot { 0.08 } else { 0.03 }));
            self.stroke(b, 4.0, WHITE.alpha(if hot { 0.55 } else { 0.35 }), 1.2);
        }
    }

    fn text(&self, s: &str, f: &IDWriteTextFormat, r: D2D_RECT_F, c: Rgba) {
        let (Some(rt), Some(b)) = (self.rt.as_ref(), self.brush.as_ref()) else { return };
        let t = wtext(s);
        unsafe {
            b.SetColor(&col(c));
            rt.DrawText(&t, f, &r, b, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
        }
    }

    fn glyph(&self, code: u16, r: D2D_RECT_F, c: Rgba) {
        let s = String::from_utf16_lossy(&[code]);
        self.text(&s, &self.fonts.icon, r, c);
    }

    fn measure(&self, s: &str, f: &IDWriteTextFormat) -> f32 {
        let t = wtext(s);
        unsafe {
            let Ok(l) = self.dw.CreateTextLayout(&t, f, 1000.0, 100.0) else { return 0.0 };
            let mut m = DWRITE_TEXT_METRICS::default();
            let _ = l.GetMetrics(&mut m);
            m.width
        }
    }

    fn hot(&self, w: W) -> bool {
        self.hover == Some(w) || self.drag.map(W::Slider) == Some(w)
    }

    fn switch(&self, x: f32, cy: f32, on: bool, hot: bool) {
        let r = rect(x, cy - 10.0, x + 40.0, cy + 10.0);
        if on {
            let a = self.accent();
            self.fill(r, 10.0, if hot { Rgba { a: 0.88, ..a } } else { a });
            self.circle(r.right - 10.0, cy, if hot { 7.0 } else { 6.5 }, self.on_accent());
        } else {
            self.fill(r, 10.0, WHITE.alpha(if hot { 0.08 } else { 0.03 }));
            self.stroke(r, 10.0, WHITE.alpha(0.42), 1.0);
            self.circle(r.left + 10.0, cy, if hot { 6.0 } else { 5.5 }, WHITE.alpha(0.72));
        }
    }

    fn row_text(&self, label: &str, desc: &str, x: f32, y: f32, h: f32, right: f32) {
        if desc.is_empty() {
            self.text(label, &self.fonts.label, rect(x, y, right, y + h), TEXT);
        } else {
            let mid = y + h / 2.0;
            self.text(label, &self.fonts.label, rect(x, mid - 19.0, right, mid + 1.0), TEXT);
            self.text(desc, &self.fonts.desc, rect(x, mid + 1.0, right, mid + 18.0), SUB);
        }
    }

    fn keycaps(&self, parts: &[&str], cx: f32, cy: f32, dim: bool) {
        let gap = 5.0;
        let widths: Vec<f32> = parts.iter().map(|p| self.measure(p, &self.fonts.kbd).max(10.0) + 14.0).collect();
        let total: f32 = widths.iter().sum::<f32>() + gap * (parts.len().saturating_sub(1)) as f32;
        let mut x = cx - total / 2.0;
        for (p, w) in parts.iter().zip(widths) {
            let r = rect(x, cy - 11.0, x + w, cy + 11.0);
            self.fill(rect(r.left, r.top + 1.5, r.right, r.bottom + 1.5), 5.0, BLACK.alpha(0.35));
            self.fill(r, 5.0, WHITE.alpha(if dim { 0.06 } else { 0.1 }));
            self.stroke(r, 5.0, WHITE.alpha(0.1), 1.0);
            self.text(p, &self.fonts.kbd, r, if dim { SUB } else { TEXT });
            x += w + gap;
        }
    }

    fn paint(&mut self) {
        if !self.ensure_rt() {
            return;
        }
        self.hits.clear();
        let Some(rt) = self.rt.clone() else { return };
        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }));
        }
        self.fill(rect(0.0, 0.0, WIDTH + 40.0, HEIGHT + 40.0), 0.0, Rgba { r: 0.075, g: 0.078, b: 0.09, a: self.veil });
        self.paint_sidebar();
        let (title, sub, _) = PAGES[self.page];
        self.text(title, &self.fonts.title, rect(CX, 26.0, CR, 58.0), TEXT);
        self.text(sub, &self.fonts.sub, rect(CX, 58.0, CR, 78.0), SUB);
        match self.page {
            0 => self.page_items(),
            1 => self.page_look(),
            2 => self.page_colors(),
            3 => self.page_behavior(),
            _ => self.page_controls(),
        }
        if unsafe { rt.EndDraw(None, None) }.is_err() {
            self.rt = None;
            self.brush = None;
            self.invalidate();
        }
    }

    fn paint_sidebar(&mut self) {
        self.fill(rect(0.0, 0.0, SIDE, HEIGHT + 40.0), 0.0, BLACK.alpha(0.16));
        self.fill(rect(SIDE - 1.0, 0.0, SIDE, HEIGHT + 40.0), 0.0, HAIR);
        let a = self.accent();
        let logo = rect(22.0, 24.0, 46.0, 48.0);
        self.fill(logo, 7.0, a);
        let oa = self.on_accent();
        for (bx, top) in [(27.5, 37.5), (32.5, 33.0), (37.5, 29.0)] {
            self.fill(rect(bx, top, bx + 3.4, 43.0), 1.0, oa);
        }
        self.text("GlassHUD", &self.fonts.brand, rect(56.0, 24.0, SIDE - 12.0, 48.0), TEXT);

        for (i, (name, _, icon)) in PAGES.iter().enumerate() {
            let y = 76.0 + i as f32 * 40.0;
            let r = rect(10.0, y, SIDE - 10.0, y + 36.0);
            let w = W::Nav(i);
            let sel = self.page == i;
            if sel {
                self.fill(r, 6.0, WHITE.alpha(0.075));
                self.fill(rect(r.left, y + 10.0, r.left + 3.0, y + 26.0), 1.5, a);
            } else if self.hot(w) {
                self.fill(r, 6.0, WHITE.alpha(0.04));
            }
            self.glyph(*icon, rect(22.0, y, 46.0, y + 36.0), if sel { TEXT } else { SUB });
            self.text(name, &self.fonts.nav, rect(54.0, y, SIDE - 16.0, y + 36.0), if sel { TEXT } else { WHITE.alpha(0.72) });
            self.hits.push(Hit { w, r });
        }

        let bottom = [
            (W::OpenCfg, 0xE8A5u16, "Файл config.toml".to_string()),
            (W::Reset, 0xE72C, if self.reset_armed { "Нажми ещё раз".to_string() } else { "Сбросить всё".to_string() }),
        ];
        for (k, (w, icon, name)) in bottom.into_iter().enumerate() {
            let y = HEIGHT - 120.0 + k as f32 * 38.0;
            let r = rect(10.0, y, SIDE - 10.0, y + 34.0);
            let armed = w == W::Reset && self.reset_armed;
            if armed {
                self.fill(r, 6.0, Rgba { r: 1.0, g: 0.27, b: 0.23, a: 0.16 });
            } else if self.hot(w) {
                self.fill(r, 6.0, WHITE.alpha(0.04));
            }
            let c = if armed { Rgba { r: 1.0, g: 0.5, b: 0.45, a: 1.0 } } else { SUB };
            self.glyph(icon, rect(22.0, y, 46.0, y + 34.0), c);
            self.text(&name, &self.fonts.nav, rect(54.0, y, SIDE - 16.0, y + 34.0), c);
            self.hits.push(Hit { w, r });
        }
        self.text(
            &format!("Версия {}", env!("CARGO_PKG_VERSION")),
            &self.fonts.desc,
            rect(22.0, HEIGHT - 40.0, SIDE - 12.0, HEIGHT - 20.0),
            FAINT,
        );
    }

    fn page_items(&mut self) {
        let colw = (CR - CX - 32.0) / 2.0;
        let cols = [(CX, &[0usize, 1, 3][..]), (CX + colw + 32.0, &[2usize, 4][..])];
        for (x, groups) in cols {
            let mut y = CTOP;
            for &g in groups {
                let (name, rows) = GROUPS[g];
                self.text(name, &self.fonts.caption, rect(x, y, x + colw, y + 24.0), SUB);
                y += 28.0;
                for (k, &(i, label)) in rows.iter().enumerate() {
                    let r = rect(x - 8.0, y, x + colw + 8.0, y + 34.0);
                    let w = W::Item(i);
                    let hot = self.hot(w);
                    if hot {
                        self.fill(r, 6.0, WHITE.alpha(0.035));
                    }
                    if k > 0 {
                        self.hline(x, x + colw, y);
                    }
                    let on = self.m.items[i];
                    self.text(label, &self.fonts.label, rect(x, y, x + colw - 50.0, y + 34.0), if on { TEXT } else { WHITE.alpha(0.58) });
                    self.switch(x + colw - 40.0, y + 17.0, on, hot);
                    self.hits.push(Hit { w, r });
                    y += 34.0;
                }
                y += 14.0;
            }
        }
    }

    fn schematic(&self, kind: usize, r: D2D_RECT_F, sel: bool) {
        let a = self.accent();
        let title = Rgba { a: if sel { 1.0 } else { 0.6 }, ..a };
        let lab = WHITE.alpha(if sel { 0.32 } else { 0.2 });
        let val = WHITE.alpha(if sel { 0.8 } else { 0.45 });
        let bar = |x: f32, y: f32, w: f32, c: Rgba| self.fill(rect(x, y, x + w, y + 3.0), 1.5, c);
        let (l, t, rr, b) = (r.left, r.top, r.right, r.bottom);
        match kind {
            0 => {
                let ys = [t + 13.0, t + 26.0, t + 39.0];
                let widths: [&[f32]; 3] = [&[12.0, 8.0, 10.0], &[9.0, 13.0, 8.0, 7.0], &[12.0, 9.0]];
                for (y, ws) in ys.into_iter().zip(widths) {
                    bar(l + 14.0, y, 13.0, title);
                    let mut x = l + 34.0;
                    for w in ws {
                        bar(x, y, *w, val);
                        x += w + 5.0;
                    }
                }
            }
            1 => {
                let mut y = t + 9.0;
                for g in 0..2 {
                    bar(l + 14.0, y, 14.0, title);
                    y += 8.0;
                    for _ in 0..(if g == 0 { 2 } else { 1 }) {
                        bar(l + 14.0, y, 22.0, lab);
                        bar(rr - 14.0 - 12.0, y, 12.0, val);
                        y += 8.0;
                    }
                    y += 4.0;
                }
                let _ = b;
            }
            _ => {
                let y = (t + b) / 2.0 - 1.5;
                let mut x = l + 12.0;
                for k in 0..5 {
                    bar(x, y, 7.0, if k == 0 { title } else { lab });
                    x += 10.0;
                    bar(x, y, 9.0, val);
                    x += 15.0;
                    if x > rr - 30.0 {
                        break;
                    }
                }
            }
        }
    }

    fn page_look(&mut self) {
        self.text("Макет", &self.fonts.caption, rect(CX, CTOP, CR, CTOP + 24.0), SUB);
        let gap = 12.0;
        let cw = (CR - CX - gap * 2.0) / 3.0;
        let top = CTOP + 30.0;
        for (i, (_, name)) in LAYOUTS.iter().enumerate() {
            let x = CX + i as f32 * (cw + gap);
            let card = rect(x, top, x + cw, top + 92.0);
            let w = W::Layout(i);
            let sel = self.m.layout == i;
            let hot = self.hot(w);
            self.fill(card, 8.0, WHITE.alpha(if sel { 0.06 } else if hot { 0.045 } else { 0.025 }));
            if sel {
                self.stroke(card, 8.0, self.accent(), 1.5);
            } else {
                self.stroke(card, 8.0, WHITE.alpha(if hot { 0.14 } else { 0.08 }), 1.0);
            }
            let prev = rect(x + 8.0, top + 8.0, x + cw - 8.0, top + 62.0);
            self.fill(prev, 5.0, BLACK.alpha(0.28));
            self.schematic(i, prev, sel);
            self.text(name, &self.fonts.center, rect(x, top + 64.0, x + cw, top + 88.0), if sel { TEXT } else { SUB });
            self.hits.push(Hit { w, r: card });
        }

        let mut y = top + 92.0 + 14.0;
        for (i, (name, desc, min, max)) in SLIDERS.iter().enumerate() {
            if i > 0 {
                self.hline(CX, CR, y);
            }
            let h = 48.0;
            self.row_text(name, desc, CX, y, h, CX + 200.0);
            let (l, r) = (CX + 220.0, CR - 70.0);
            let cy = y + h / 2.0;
            let v = self.m.sliders[i];
            let t = (v - min) as f32 / (max - min) as f32;
            let kx = l + t * (r - l);
            let w = W::Slider(i);
            let hot = self.hot(w);
            self.fill(rect(l, cy - 2.0, r, cy + 2.0), 2.0, WHITE.alpha(0.16));
            self.fill(rect(l, cy - 2.0, kx, cy + 2.0), 2.0, self.accent());
            self.circle(kx, cy + 1.0, 9.5, BLACK.alpha(0.35));
            self.circle(kx, cy, 9.0, Rgba { r: 0.96, g: 0.96, b: 0.97, a: 1.0 });
            self.circle(kx, cy, if hot { 4.5 } else { 3.5 }, self.accent());
            self.text(&value_label(i, v), &self.fonts.value, rect(r + 8.0, y, CR, y + h), TEXT);
            self.hits.push(Hit { w, r: rect(l - 12.0, y + 6.0, r + 12.0, y + h - 6.0) });
            y += h;
        }

        self.hline(CX, CR, y);
        let h = 48.0;
        self.row_text("Подложка", "Стекло и размытие фона", CX, y, h, CX + 195.0);
        let mut gx = CR;
        for i in (0..3).rev() {
            let name = GLASS_STYLES[i].1;
            let tw = self.measure(name, &self.fonts.label);
            let chip_w = tw + 24.0;
            let chip = rect(gx - chip_w, y + 9.0, gx, y + h - 9.0);
            let w = W::Glass(i);
            let sel = self.m.glass == i;
            let hot = self.hot(w);
            self.fill(chip, 14.0, WHITE.alpha(if sel { 0.08 } else if hot { 0.07 } else { 0.035 }));
            if sel {
                self.stroke(chip, 14.0, self.accent(), 1.5);
            } else {
                self.stroke(chip, 14.0, WHITE.alpha(if hot { 0.16 } else { 0.08 }), 1.0);
            }
            self.text(name, &self.fonts.center, chip, if sel { TEXT } else { SUB });
            self.hits.push(Hit { w, r: chip });
            gx -= chip_w + 8.0;
        }
    }

    fn page_colors(&mut self) {
        let y = CTOP - 6.0;
        let h = 50.0;
        let w_master = W::Toggle(T_VENDOR);
        let mhot = self.hot(w_master);
        let mrect = rect(CX - 10.0, y + 1.0, CR + 10.0, y + h);
        if mhot {
            self.fill(mrect, 6.0, WHITE.alpha(0.03));
        }
        let v_cpu = if vendor::cpu() == vendor::Vendor::Other { "—" } else { vendor::name(vendor::cpu()) };
        let v_gpu = if vendor::gpu() == vendor::Vendor::Other { "—" } else { vendor::name(vendor::gpu()) };
        let v_desc = format!("CPU: {v_cpu} • GPU: {v_gpu} — автоцвет для отмеченных строк");
        self.row_text("Цвета по железу", &v_desc, CX, y, h, CR - 60.0);
        self.switch(CR - 40.0, y + h / 2.0, self.m.toggles[T_VENDOR], mhot);
        self.hits.push(Hit { w: w_master, r: mrect });

        let mut y = y + h + 8.0;
        self.text("Заголовки строк", &self.fonts.caption, rect(CX, y, CR, y + 22.0), SUB);
        y += 26.0;
        let rh = 44.0;
        for g in 0..5 {
            if g > 0 {
                self.hline(CX, CR, y);
            }
            let (title, sub, _, _) = GROUP_COLOR_INFO[g];
            let eff = Rgba { a: 1.0, ..self.effective_group_color(g) };
            let cy = y + rh / 2.0;

            self.circle(CX + 8.0, cy, 6.5, eff);
            self.ring(CX + 8.0, cy, 6.5, WHITE.alpha(0.25), 1.0);
            self.text(title, &self.fonts.caption, rect(CX + 22.0, cy - 17.0, CX + 200.0, cy + 1.0), TEXT);
            self.text(sub, &self.fonts.desc, rect(CX + 22.0, cy + 1.0, CX + 200.0, cy + 16.0), SUB);

            let chip = rect(CR - 266.0, y + 8.0, CR - 134.0, y + rh - 8.0);
            let wc = W::GroupColor(g);
            let chot = self.hot(wc);
            self.fill(chip, 14.0, WHITE.alpha(if chot { 0.09 } else { 0.045 }));
            self.stroke(chip, 14.0, WHITE.alpha(if chot { 0.18 } else { 0.08 }), 1.0);
            self.circle(chip.left + 15.0, cy, 6.5, eff);
            self.ring(chip.left + 15.0, cy, 6.5, WHITE.alpha(0.25), 1.0);
            self.text(&eff.to_hex_rgb(), &self.fonts.label, rect(chip.left + 27.0, chip.top, chip.right - 6.0, chip.bottom), TEXT);
            self.hits.push(Hit { w: wc, r: chip });

            let ar = rect(CR - 124.0, y + 7.0, CR, y + rh - 7.0);
            let wa = W::GroupAuto(g);
            let ahot = self.hot(wa);
            let auto_on = self.m.toggles[T_VENDOR] && self.m.group_auto[g];
            if ahot {
                self.fill(ar, 7.0, WHITE.alpha(0.05));
            }
            let v = if g == 1 { vendor::cpu() } else { vendor::gpu() };
            let alabel = if v == vendor::Vendor::Other {
                "Авто".to_string()
            } else {
                format!("Авто ({})", vendor::name(v))
            };
            self.checkbox(ar.left + 6.0, cy, auto_on, ahot);
            self.text(&alabel, &self.fonts.desc, rect(ar.left + 28.0, ar.top, ar.right - 2.0, ar.bottom), if auto_on { TEXT } else { SUB });
            self.hits.push(Hit { w: wa, r: ar });

            y += rh;
        }

        y += 16.0;
        self.text("Основные цвета", &self.fonts.caption, rect(CX, y, CR, y + 22.0), SUB);
        y += 26.0;
        let bh = 48.0;
        self.row_text("Оверлей", "Числа, подписи и общий акцент", CX, y, bh, CX + 195.0);
        let mut x = CR;
        for i in (0..3).rev() {
            let name = COLOR_NAMES[i];
            let tw = self.measure(name, &self.fonts.label);
            let chip_w = tw + 38.0;
            let chip = rect(x - chip_w, y + 9.0, x, y + bh - 9.0);
            let w = W::Color(i);
            let hot = self.hot(w);
            self.fill(chip, 15.0, WHITE.alpha(if hot { 0.09 } else { 0.045 }));
            self.stroke(chip, 15.0, WHITE.alpha(if hot { 0.16 } else { 0.08 }), 1.0);
            let c = Rgba { a: 1.0, ..self.m.colors[i] };
            let cy = (chip.top + chip.bottom) / 2.0;
            self.circle(chip.left + 15.0, cy, 7.0, c);
            self.ring(chip.left + 15.0, cy, 7.0, WHITE.alpha(0.25), 1.0);
            self.text(name, &self.fonts.label, rect(chip.left + 27.0, chip.top, chip.right, chip.bottom), TEXT);
            self.hits.push(Hit { w, r: chip });
            x -= chip_w + 8.0;
        }
    }

    fn toggle_disabled(&self, i: usize) -> bool {
        (i == 1 && !self.m.toggles[0]) || (i == 4 && self.m.layout != 1)
    }

    fn page_behavior(&mut self) {
        const BEHAVIOR_TOGGLES: [usize; 6] = [0, 1, 2, 3, 4, 6];
        let mut y = CTOP - 6.0;
        let h = 54.0;
        for (k, &i) in BEHAVIOR_TOGGLES.iter().enumerate() {
            let (_, label, desc) = TOGGLES[i];
            if k > 0 {
                self.hline(CX, CR, y);
            }
            let disabled = self.toggle_disabled(i);
            let w = W::Toggle(i);
            let hot = !disabled && self.hot(w);
            let r = rect(CX - 10.0, y + 1.0, CR + 10.0, y + h);
            if hot {
                self.fill(r, 6.0, WHITE.alpha(0.03));
            }
            if disabled {
                let mid = y + h / 2.0;
                self.text(label, &self.fonts.label, rect(CX, mid - 19.0, CR - 60.0, mid + 1.0), FAINT);
                self.text(desc, &self.fonts.desc, rect(CX, mid + 1.0, CR - 60.0, mid + 18.0), WHITE.alpha(0.24));
                let sw = rect(CR - 40.0, y + h / 2.0 - 10.0, CR, y + h / 2.0 + 10.0);
                self.fill(sw, 10.0, WHITE.alpha(0.02));
                self.stroke(sw, 10.0, WHITE.alpha(0.18), 1.0);
                let kx = if self.m.toggles[i] { sw.right - 10.0 } else { sw.left + 10.0 };
                self.circle(kx, y + h / 2.0, 5.5, WHITE.alpha(0.28));
            } else {
                self.row_text(label, desc, CX, y, h, CR - 60.0);
                self.switch(CR - 40.0, y + h / 2.0, self.m.toggles[i], hot);
                self.hits.push(Hit { w, r });
            }
            y += h;
        }
    }

    fn page_controls(&mut self) {
        self.text("Горячие клавиши", &self.fonts.caption, rect(CX, CTOP, CR, CTOP + 24.0), SUB);
        let mut y = CTOP + 28.0;
        let h = 58.0;
        for (i, (_, label, desc)) in HOTKEYS.iter().enumerate() {
            if i > 0 {
                self.hline(CX, CR, y);
            }
            self.row_text(label, desc, CX, y, h, CR - 264.0);
            let f = rect(CR - 250.0, y + 12.0, CR, y + h - 12.0);
            let w = W::Hotkey(i);
            let capturing = self.capture == Some(i);
            let hot = self.hot(w);
            self.fill(f, 7.0, BLACK.alpha(if hot || capturing { 0.3 } else { 0.2 }));
            self.stroke(f, 7.0, if capturing { self.accent() } else { WHITE.alpha(if hot { 0.16 } else { 0.08 }) }, if capturing { 1.5 } else { 1.0 });
            let cy = (f.top + f.bottom) / 2.0;
            let cx = (f.left + f.right) / 2.0;
            if capturing {
                self.text("Нажми сочетание…", &self.fonts.center, f, SUB);
            } else if self.m.hotkeys[i].trim().is_empty() {
                self.text("Не задано", &self.fonts.center, f, FAINT);
            } else {
                let parts: Vec<&str> = self.m.hotkeys[i].split('+').map(|p| p.trim()).collect();
                self.keycaps(&parts, cx, cy, false);
            }
            self.hits.push(Hit { w, r: f });
            y += h;
        }
        let hint = if self.capture_hint {
            "Для букв и цифр нужен модификатор: Ctrl, Shift или Alt."
        } else {
            "Клик по полю и нужное сочетание. Esc — отмена, Backspace — убрать."
        };
        let hint_col = if self.capture_hint { Rgba { r: 1.0, g: 0.78, b: 0.35, a: 0.95 } } else { FAINT };
        self.text(hint, &self.fonts.desc, rect(CX, y + 2.0, CR, y + 20.0), hint_col);

        y += 42.0;
        self.text("Мышь", &self.fonts.caption, rect(CX, y, CR, y + 24.0), SUB);
        y += 28.0;
        let rows: [(&[&str], &str); 3] = [
            (&["Shift", "ЛКМ"], "Перетащить панель"),
            (&["Shift", "Край"], "Изменить масштаб"),
            (&["Shift", "Колесо"], "Масштаб"),
        ];
        for (k, (keys, what)) in rows.iter().enumerate() {
            if k > 0 {
                self.hline(CX, CR, y);
            }
            self.text(what, &self.fonts.label, rect(CX, y, CR - 230.0, y + 42.0), TEXT);
            self.keycaps(keys, CR - 105.0, y + 21.0, true);
            y += 42.0;
        }
    }

    fn hit(&self, x: f32, y: f32) -> Option<W> {
        self.hits.iter().find(|h| inside(&h.r, x, y)).map(|h| h.w)
    }

    fn to_dip(&self, lp: LPARAM) -> (f32, f32) {
        let s = self.scale();
        let x = (lp.0 & 0xFFFF) as i16 as f32;
        let y = ((lp.0 >> 16) & 0xFFFF) as i16 as f32;
        (x / s, y / s)
    }

    fn invalidate(&self) {
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    fn set_capture(&mut self, next: Option<usize>) {
        if self.capture.is_some() != next.is_some() {
            util::suspend_overlay_hotkeys(next.is_some());
        }
        self.capture = next;
        self.capture_hint = false;
    }

    fn flush_slider(&mut self) {
        if let Some(i) = self.dirty_slider.take() {
            write_slider(i, self.m.sliders[i]);
        }
    }

    fn slider_to(&mut self, i: usize, x: f32) {
        let (l, r) = (CX + 220.0, CR - 70.0);
        let (_, _, min, max) = SLIDERS[i];
        let t = ((x - l) / (r - l)).clamp(0.0, 1.0);
        let v = min + (t * (max - min) as f32).round() as i32;
        if v != self.m.sliders[i] {
            self.m.sliders[i] = v;
            self.dirty_slider = Some(i);
            self.invalidate();
            unsafe {
                SetTimer(Some(self.hwnd), TIMER_SLIDER, 200, None);
            }
        }
    }

    fn mouse_move(&mut self, lp: LPARAM) {
        let (x, y) = self.to_dip(lp);
        if !self.tracking {
            let mut tme = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: self.hwnd,
                dwHoverTime: 0,
            };
            unsafe {
                let _ = TrackMouseEvent(&mut tme);
            }
            self.tracking = true;
        }
        if let Some(i) = self.drag {
            self.slider_to(i, x);
            return;
        }
        let h = self.hit(x, y);
        if h != self.hover {
            self.hover = h;
            self.invalidate();
        }
    }

    fn mouse_down(&mut self, lp: LPARAM) {
        let (x, y) = self.to_dip(lp);
        let h = self.hit(x, y);
        if self.capture.is_some() && !matches!(h, Some(W::Hotkey(_))) {
            self.set_capture(None);
        }
        if let Some(W::Slider(i)) = h {
            self.drag = Some(i);
            unsafe {
                SetCapture(self.hwnd);
            }
            self.slider_to(i, x);
        } else {
            self.press = h;
        }
        self.invalidate();
    }

    fn mouse_up(&mut self, lp: LPARAM) -> Option<Deferred> {
        let (x, y) = self.to_dip(lp);
        if self.drag.take().is_some() {
            unsafe {
                let _ = ReleaseCapture();
                let _ = KillTimer(Some(self.hwnd), TIMER_SLIDER);
            }
            self.flush_slider();
            self.invalidate();
            return None;
        }
        let pressed = self.press.take();
        self.invalidate();
        let h = self.hit(x, y);
        if pressed.is_none() || pressed != h {
            return None;
        }
        self.click(h?)
    }

    fn click(&mut self, w: W) -> Option<Deferred> {
        if w != W::Reset && self.reset_armed {
            self.reset_armed = false;
        }
        match w {
            W::Nav(i) => {
                self.page = i;
                self.set_capture(None);
                self.hover = None;
            }
            W::Item(i) => {
                self.m.items[i] = !self.m.items[i];
                write_items(&self.m);
            }
            W::Layout(i) => {
                self.m.layout = i;
                config::set_values(&[("layout", quote(LAYOUTS[i].0))]);
            }
            W::Glass(i) => {
                let was_clear = self.m.glass == 0;
                self.m.glass = i;
                if i == 0 {
                    config::set_values(&[
                        ("glass.style", quote(GLASS_STYLES[i].0)),
                        ("glass.border", "false".into()),
                        ("glass.highlight", "false".into()),
                    ]);
                } else if was_clear {
                    config::set_values(&[
                        ("glass.style", quote(GLASS_STYLES[i].0)),
                        ("glass.border", "true".into()),
                        ("glass.highlight", "true".into()),
                    ]);
                } else {
                    config::set_values(&[("glass.style", quote(GLASS_STYLES[i].0))]);
                }
            }
            W::Toggle(T_AUTOSTART) => return Some(Deferred::Autostart(!self.m.toggles[T_AUTOSTART])),
            W::Toggle(T_VENDOR) => {
                let on = !self.m.toggles[T_VENDOR];
                self.m.toggles[T_VENDOR] = on;
                if on && self.m.group_auto.iter().all(|&a| !a) {
                    self.m.group_auto = [true; 5];
                    config::set_values(&[
                        ("vendor_colors", "true".into()),
                        ("auto_colors.fps", "true".into()),
                        ("auto_colors.cpu", "true".into()),
                        ("auto_colors.gpu", "true".into()),
                        ("auto_colors.ram", "true".into()),
                        ("auto_colors.mouse", "true".into()),
                    ]);
                } else {
                    config::set_values(&[("vendor_colors", on.to_string())]);
                }
            }
            W::Toggle(i) => {
                self.m.toggles[i] = !self.m.toggles[i];
                config::set_values(&[(TOGGLES[i].0, self.m.toggles[i].to_string())]);
            }
            W::Color(i) => return Some(Deferred::Pick(i)),
            W::GroupColor(g) => return Some(Deferred::PickGroup(g)),
            W::GroupAuto(g) => {
                if self.m.toggles[T_VENDOR] && self.m.group_auto[g] {
                    self.m.group_auto[g] = false;
                    if self.m.group_auto.iter().all(|&a| !a) {
                        self.m.toggles[T_VENDOR] = false;
                        config::set_values(&[(GROUP_COLOR_INFO[g].3, "false".into()), ("vendor_colors", "false".into())]);
                    } else {
                        config::set_values(&[(GROUP_COLOR_INFO[g].3, "false".into())]);
                    }
                } else if !self.m.toggles[T_VENDOR] {
                    self.m.toggles[T_VENDOR] = true;
                    self.m.group_auto = [false; 5];
                    self.m.group_auto[g] = true;
                    config::set_values(&[
                        ("vendor_colors", "true".into()),
                        ("auto_colors.fps", self.m.group_auto[0].to_string()),
                        ("auto_colors.cpu", self.m.group_auto[1].to_string()),
                        ("auto_colors.gpu", self.m.group_auto[2].to_string()),
                        ("auto_colors.ram", self.m.group_auto[3].to_string()),
                        ("auto_colors.mouse", self.m.group_auto[4].to_string()),
                    ]);
                } else {
                    self.m.group_auto[g] = true;
                    config::set_values(&[(GROUP_COLOR_INFO[g].3, "true".into())]);
                }
            }
            W::Hotkey(i) => {
                let next = if self.capture == Some(i) { None } else { Some(i) };
                self.set_capture(next);
            }
            W::OpenCfg => util::shell_open(&config::path().to_string_lossy()),
            W::Reset if !self.reset_armed => {
                self.reset_armed = true;
                unsafe {
                    SetTimer(Some(self.hwnd), TIMER_RESET, 3000, None);
                }
            }
            W::Reset => {
                self.reset_armed = false;
                self.dirty_slider = None;
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), TIMER_RESET);
                    let _ = KillTimer(Some(self.hwnd), TIMER_SLIDER);
                }
                config::reset_keep_pos();
                self.m = load_model();
            }
            W::Slider(_) => {}
        }
        self.invalidate();
        None
    }

    fn key(&mut self, vk: u32) -> bool {
        let Some(i) = self.capture else {
            return vk != 0x1B;
        };
        let key = HOTKEYS[i].0;
        match vk {
            0x1B => self.set_capture(None),
            0x08 => {
                self.set_capture(None);
                self.m.hotkeys[i].clear();
                config::set_values(&[(key, quote(""))]);
            }
            0x10 | 0x11 | 0x12 | 0x5B | 0x5C | 0xA0..=0xA5 => return true,
            _ => {
                let Some(name) = hotkey_name(vk) else { return true };
                let is_alnum = matches!(vk, 0x30..=0x39 | 0x41..=0x5A);
                let mut parts: Vec<String> = Vec::new();
                if down(VK_CONTROL.0) {
                    parts.push("Ctrl".into());
                }
                if down(VK_SHIFT.0) {
                    parts.push("Shift".into());
                }
                if down(VK_MENU.0) {
                    parts.push("Alt".into());
                }
                if down(VK_LWIN.0) || down(VK_RWIN.0) {
                    parts.push("Win".into());
                }
                if is_alnum && parts.is_empty() {
                    self.capture_hint = true;
                    self.invalidate();
                    return true;
                }
                parts.push(name);
                let combo = parts.join("+");
                let other = 1 - i;
                self.m.hotkeys[i] = combo.clone();
                self.set_capture(None);
                if self.m.hotkeys[other].eq_ignore_ascii_case(&combo) {
                    self.m.hotkeys[other].clear();
                    config::set_values(&[(key, quote(&combo)), (HOTKEYS[other].0, "\"\"".into())]);
                } else {
                    config::set_values(&[(key, quote(&combo))]);
                }
            }
        }
        self.invalidate();
        true
    }
}

fn run_deferred(hwnd: HWND, d: Deferred) {
    match d {
        Deferred::Autostart(on) => {
            if on {
                autostart::enable();
            } else {
                autostart::disable();
            }
            let now = autostart::is_enabled();
            with_ui(|u| {
                u.m.toggles[T_AUTOSTART] = now;
                u.invalidate();
            });
        }
        Deferred::Pick(i) => {
            let Some((cur, mut custom)) = with_ui(|u| (u.m.colors[i], u.custom)) else { return };
            let mut cc = CHOOSECOLORW {
                lStructSize: std::mem::size_of::<CHOOSECOLORW>() as u32,
                hwndOwner: hwnd,
                rgbResult: to_ref(cur),
                lpCustColors: custom.as_mut_ptr(),
                Flags: CC_RGBINIT | CC_FULLOPEN,
                ..Default::default()
            };
            let ok = unsafe { ChooseColorW(&mut cc) }.as_bool();
            let new = from_ref(cc.rgbResult, cur.a);
            let mut disable_vendor = false;
            with_ui(|u| {
                u.custom = custom;
                if ok {
                    u.m.colors[i] = new;
                    if i == 0 && u.m.toggles[T_VENDOR] {
                        u.m.toggles[T_VENDOR] = false;
                        disable_vendor = true;
                    }
                }
                u.hover = None;
                u.invalidate();
            });
            if ok {
                if disable_vendor {
                    config::set_values(&[(COLOR_KEYS[i], quote(&new.to_hex())), ("vendor_colors", "false".into())]);
                } else {
                    config::set_values(&[(COLOR_KEYS[i], quote(&new.to_hex()))]);
                }
            }
        }
        Deferred::PickGroup(g) => {
            let Some((cur, mut custom)) = with_ui(|u| (u.effective_group_color(g), u.custom)) else { return };
            let mut cc = CHOOSECOLORW {
                lStructSize: std::mem::size_of::<CHOOSECOLORW>() as u32,
                hwndOwner: hwnd,
                rgbResult: to_ref(cur),
                lpCustColors: custom.as_mut_ptr(),
                Flags: CC_RGBINIT | CC_FULLOPEN,
                ..Default::default()
            };
            let ok = unsafe { ChooseColorW(&mut cc) }.as_bool();
            let new = from_ref(cc.rgbResult, 1.0);
            let mut disable_vendor = false;
            with_ui(|u| {
                u.custom = custom;
                if ok {
                    u.m.group_colors[g] = Some(new);
                    u.m.group_auto[g] = false;
                    if u.m.toggles[T_VENDOR] && u.m.group_auto.iter().all(|&a| !a) {
                        u.m.toggles[T_VENDOR] = false;
                        disable_vendor = true;
                    }
                }
                u.hover = None;
                u.invalidate();
            });
            if ok {
                let (_, _, ckey, akey) = GROUP_COLOR_INFO[g];
                if disable_vendor {
                    config::set_values(&[(ckey, quote(&new.to_hex())), (akey, "false".into()), ("vendor_colors", "false".into())]);
                } else {
                    config::set_values(&[(ckey, quote(&new.to_hex())), (akey, "false".into())]);
                }
            }
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            with_ui(|u| u.paint());
            let _ = ValidateRect(Some(hwnd), None);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_SIZE => {
            with_ui(|u| u.resize());
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            with_ui(|u| u.mouse_move(lp));
            LRESULT(0)
        }
        WM_MOUSELEAVE_ => {
            with_ui(|u| {
                u.tracking = false;
                if u.hover.is_some() {
                    u.hover = None;
                    u.invalidate();
                }
            });
            LRESULT(0)
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            with_ui(|u| u.mouse_down(lp));
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if let Some(Some(d)) = with_ui(|u| u.mouse_up(lp)) {
                run_deferred(hwnd, d);
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            with_ui(|u| {
                if u.drag.take().is_some() {
                    let _ = KillTimer(Some(u.hwnd), TIMER_SLIDER);
                    u.flush_slider();
                    u.invalidate();
                }
            });
            LRESULT(0)
        }
        WM_DPICHANGED => {
            if lp.0 != 0 {
                let rc = *(lp.0 as *const RECT);
                let _ = SetWindowPos(hwnd, None, rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top, SWP_NOZORDER | SWP_NOACTIVATE);
            }
            let dpi = (wp.0 & 0xFFFF) as f32;
            with_ui(|u| {
                if let Some(rt) = u.rt.as_ref() {
                    rt.SetDpi(dpi, dpi);
                }
                u.resize();
                u.invalidate();
            });
            LRESULT(0)
        }
        WM_SETCURSOR => {
            let hot = with_ui(|u| u.hover.is_some() || u.drag.is_some()).unwrap_or(false);
            if hot && (lp.0 & 0xFFFF) as u32 == HTCLIENT {
                if let Ok(c) = LoadCursorW(None, IDC_HAND) {
                    SetCursor(Some(c));
                }
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let capturing = with_ui(|u| u.capture.is_some()).unwrap_or(false);
            let handled = with_ui(|u| u.key(wp.0 as u32)).unwrap_or(true);
            if !handled {
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
            if msg == WM_SYSKEYDOWN && !capturing {
                return DefWindowProcW(hwnd, msg, wp, lp);
            }
            LRESULT(0)
        }
        WM_SYSKEYUP | WM_SYSCHAR => {
            if with_ui(|u| u.capture.is_some()).unwrap_or(false) {
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_ACTIVATE => {
            if (wp.0 & 0xFFFF) != 0 {
                with_ui(|u| {
                    if u.drag.is_none() && u.capture.is_none() && u.dirty_slider.is_none() {
                        u.m = load_model();
                        u.invalidate();
                    }
                });
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_KILLFOCUS => {
            with_ui(|u| {
                if u.capture.is_some() {
                    u.set_capture(None);
                    u.invalidate();
                }
            });
            LRESULT(0)
        }
        WM_TIMER => {
            let _ = KillTimer(Some(hwnd), wp.0);
            if wp.0 == TIMER_RESET {
                with_ui(|u| {
                    u.reset_armed = false;
                    u.invalidate();
                });
            } else {
                with_ui(|u| u.flush_slider());
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            with_ui(|u| {
                if u.capture.is_some() {
                    u.set_capture(None);
                }
                u.flush_slider();
            });
            UI.with(|u| {
                if let Ok(mut g) = u.try_borrow_mut() {
                    g.take();
                }
            });
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

struct SettingsGuard {
    h: windows::Win32::Foundation::HANDLE,
    owned: bool,
}

impl Drop for SettingsGuard {
    fn drop(&mut self) {
        if !self.h.is_invalid() {
            unsafe {
                if self.owned {
                    let _ = windows::Win32::System::Threading::ReleaseMutex(self.h);
                }
                let _ = windows::Win32::Foundation::CloseHandle(self.h);
            }
        }
    }
}

pub fn run() {
    unsafe {
        let Ok(h_mutex) = CreateMutexW(None, true, w!("Local\\GlassHUD.Settings")) else {
            return;
        };
        let already = windows::Win32::Foundation::GetLastError() == windows::Win32::Foundation::ERROR_ALREADY_EXISTS;
        let _guard = SettingsGuard { h: h_mutex, owned: !already };
        if already {
            if let Ok(h) = FindWindowW(CLASS, PCWSTR::null()) {
                let _ = ShowWindow(h, SW_RESTORE);
                let _ = SetForegroundWindow(h);
            }
            return;
        }
        let Ok(factory) = D2D1CreateFactory::<ID2D1Factory>(D2D1_FACTORY_TYPE_SINGLE_THREADED, None) else { return };
        let Ok(dw) = DWriteCreateFactory::<IDWriteFactory>(DWRITE_FACTORY_TYPE_SHARED) else { return };
        let Some(fonts) = make_fonts(&dw) else { return };

        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: CLASS,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
            hIcon: LoadIconW(Some(hinst.into()), PCWSTR::from_raw(std::ptr::without_provenance(1))).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassExW(&wc);

        let dpi = GetDpiForSystem();
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let mut r = RECT {
            left: 0,
            top: 0,
            right: (WIDTH * dpi as f32 / 96.0).round() as i32,
            bottom: (HEIGHT * dpi as f32 / 96.0).round() as i32,
        };
        let _ = AdjustWindowRectExForDpi(&mut r, style, false, WINDOW_EX_STYLE(0), dpi);
        let Ok(hwnd) = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CLASS,
            w!("Настройки GlassHUD"),
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            r.right - r.left,
            r.bottom - r.top,
            None,
            None,
            Some(hinst.into()),
            None,
        ) else {
            return;
        };
        let veil = setup_glass(hwnd);
        let ui = Ui {
            hwnd,
            factory,
            dw,
            fonts,
            rt: None,
            brush: None,
            m: load_model(),
            page: 0,
            hits: Vec::new(),
            hover: None,
            press: None,
            drag: None,
            dirty_slider: None,
            capture: None,
            capture_hint: false,
            reset_armed: false,
            custom: [COLORREF(0xFFFFFF); 16],
            tracking: false,
            veil,
        };
        UI.with(|u| *u.borrow_mut() = Some(ui));
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
