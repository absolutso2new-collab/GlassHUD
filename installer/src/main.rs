#![windows_subsystem = "windows"]

use std::cell::RefCell;
use std::ffi::c_void;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use windows::core::{s, w, BOOL, Interface, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dwm::{DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMWINDOWATTRIBUTE};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{GetStockObject, InvalidateRect, ValidateRect, BLACK_BRUSH, HBRUSH};
use windows::Win32::Security::Cryptography::{
    CertAddEncodedCertificateToStore, CertCloseStore, CertDeleteCertificateFromStore, CertFindCertificateInStore,
    CertOpenStore, CERT_FIND_SUBJECT_STR_W, CERT_OPEN_STORE_FLAGS, CERT_STORE_ADD_REPLACE_EXISTING,
    CERT_STORE_PROV_SYSTEM_W, CERT_SYSTEM_STORE_LOCAL_MACHINE, PKCS_7_ASN_ENCODING, X509_ASN_ENCODING,
};
use windows::Win32::Security::{GetTokenInformation, LookupAccountSidW, SID_NAME_USE, TokenUser, TOKEN_QUERY, TOKEN_USER};
use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_DELAY_UNTIL_REBOOT};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, IPersistFile, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::LibraryLoader::{
    GetModuleHandleW, GetProcAddress, SetDefaultDllDirectories, LOAD_LIBRARY_SEARCH_SYSTEM32,
};
use windows::Win32::System::Threading::{OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, GetDpiForSystem, GetDpiForWindow, SetProcessDpiAwarenessContext,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, DPI_AWARENESS_CONTEXT_SYSTEM_AWARE,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
use windows::Win32::UI::WindowsAndMessaging::*;

static APP: &[u8] = include_bytes!("../payload/glasshud.exe");
static PAWNIO: &[u8] = include_bytes!("../payload/PawnIO_setup.exe");
static TOP: &[u8] = include_bytes!("../payload/glasshud_top.exe");
static CERT: &[u8] = include_bytes!("../payload/glasshud.cer");
const CERT_NAME: &str = "GlassHUD Local Signing";

const VERSION: &str = env!("CARGO_PKG_VERSION");
const UNINSTALL_KEY: &str = r"HKLM\Software\Microsoft\Windows\CurrentVersion\Uninstall\GlassHUD";
const RUN_KEY_USER: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_KEY_MACHINE: &str = r"HKLM\Software\Microsoft\Windows\CurrentVersion\Run";
const NO_WINDOW: u32 = 0x0800_0000;
const DETACHED: u32 = 0x0000_0008;

const WM_STATUS: u32 = WM_APP + 1;
const WM_FINISHED: u32 = WM_APP + 2;

static STATUS: Mutex<String> = Mutex::new(String::new());
static TASK_OK: AtomicBool = AtomicBool::new(false);

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn remove_cert() {
    unsafe {
        let Ok(store) = CertOpenStore(
            CERT_STORE_PROV_SYSTEM_W,
            Default::default(),
            None,
            CERT_OPEN_STORE_FLAGS(CERT_SYSTEM_STORE_LOCAL_MACHINE),
            Some(w!("Root").as_ptr() as *const c_void),
        ) else {
            return;
        };
        let subject = wide(CERT_NAME);
        let enc = X509_ASN_ENCODING | PKCS_7_ASN_ENCODING;
        loop {
            let ctx = CertFindCertificateInStore(
                store,
                enc,
                0,
                CERT_FIND_SUBJECT_STR_W,
                Some(subject.as_ptr() as *const c_void),
                None,
            );
            if ctx.is_null() {
                break;
            }
            if CertDeleteCertificateFromStore(ctx).is_err() {
                let _ = windows::Win32::Security::Cryptography::CertFreeCertificateContext(Some(ctx));
                break;
            }
        }
        let _ = CertCloseStore(Some(store), 0);
    }
}

fn install_cert(der: &[u8]) -> Result<(), String> {
    remove_cert();
    unsafe {
        let store = CertOpenStore(
            CERT_STORE_PROV_SYSTEM_W,
            Default::default(),
            None,
            CERT_OPEN_STORE_FLAGS(CERT_SYSTEM_STORE_LOCAL_MACHINE),
            Some(w!("Root").as_ptr() as *const c_void),
        )
        .map_err(|e| format!("CertOpenStore: {e}"))?;
        let enc = X509_ASN_ENCODING | PKCS_7_ASN_ENCODING;
        let res = CertAddEncodedCertificateToStore(Some(store), enc, der, CERT_STORE_ADD_REPLACE_EXISTING, None)
            .map_err(|e| format!("CertAddEncodedCertificateToStore: {e}"));
        let _ = CertCloseStore(Some(store), 0);
        res
    }
}

fn launch_app(task_ok: bool) {
    let exe = install_dir().join("glasshud.exe");
    let started = task_ok && run(&sys32("schtasks.exe"), &["/Run", "/TN", "GlassHUD"]) == Some(0);
    if !started {
        let _ = Command::new(&exe).creation_flags(NO_WINDOW | DETACHED).spawn();
    }
}

fn sys32(name: &str) -> String {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    PathBuf::from(root).join("System32").join(name).to_string_lossy().into_owned()
}

fn create_shortcut(lnk: &std::path::Path, target: &str) {
    unsafe {
        let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let res = (|| -> windows::core::Result<()> {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            let target_w = wide(target);
            link.SetPath(PCWSTR(target_w.as_ptr()))?;
            link.SetIconLocation(PCWSTR(target_w.as_ptr()), 0)?;
            link.SetDescription(w!("GlassHUD"))?;
            link.SetShowCmd(SW_SHOWNORMAL)?;
            let pf: IPersistFile = link.cast()?;
            let lnk_w = wide(&lnk.to_string_lossy());
            pf.Save(PCWSTR(lnk_w.as_ptr()), true)?;
            Ok(())
        })();
        let _ = res;
        if init.is_ok() {
            CoUninitialize();
        }
    }
}

fn run(program: &str, args: &[&str]) -> Option<i32> {
    Command::new(program).args(args).creation_flags(NO_WINDOW).status().ok().and_then(|s| s.code())
}

fn install_dir() -> PathBuf {
    PathBuf::from(std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".into())).join("GlassHUD")
}

fn shortcut_path() -> PathBuf {
    PathBuf::from(std::env::var("ProgramData").unwrap_or_else(|_| r"C:\ProgramData".into()))
        .join(r"Microsoft\Windows\Start Menu\Programs\GlassHUD.lnk")
}

/// Определяет реального интерактивного пользователя по владельцу процесса Explorer (корректно даже при UAC от другого админа).
fn shell_user_name() -> Option<String> {
    unsafe {
        let shell = GetShellWindow();
        if shell.is_invalid() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(shell, Some(&mut pid));
        if pid == 0 {
            return None;
        }
        let proc_h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut tok = HANDLE::default();
        let ok = OpenProcessToken(proc_h, TOKEN_QUERY, &mut tok).is_ok();
        let _ = CloseHandle(proc_h);
        if !ok {
            return None;
        }
        let mut needed = 0u32;
        let _ = GetTokenInformation(tok, TokenUser, None, 0, &mut needed);
        if needed == 0 {
            let _ = CloseHandle(tok);
            return None;
        }
        let mut buf = vec![0u8; needed as usize];
        let got = GetTokenInformation(tok, TokenUser, Some(buf.as_mut_ptr() as *mut c_void), needed, &mut needed).is_ok();
        let _ = CloseHandle(tok);
        if !got {
            return None;
        }
        let tu = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut name = [0u16; 256];
        let mut domain = [0u16; 256];
        let mut name_len = name.len() as u32;
        let mut dom_len = domain.len() as u32;
        let mut use_kind = SID_NAME_USE::default();
        LookupAccountSidW(
            PCWSTR::null(),
            tu.User.Sid,
            Some(PWSTR(name.as_mut_ptr())),
            &mut name_len,
            Some(PWSTR(domain.as_mut_ptr())),
            &mut dom_len,
            &mut use_kind,
        )
        .ok()?;
        let u = String::from_utf16_lossy(&name[..name_len as usize]);
        let d = String::from_utf16_lossy(&domain[..dom_len as usize]);
        if u.is_empty() {
            None
        } else if d.is_empty() {
            Some(u)
        } else {
            Some(format!("{d}\\{u}"))
        }
    }
}

fn user_name() -> String {
    if let Some(u) = shell_user_name() {
        return u;
    }
    let user = std::env::var("USERNAME").unwrap_or_default();
    match std::env::var("USERDOMAIN") {
        Ok(d) if !d.is_empty() => format!("{d}\\{user}"),
        _ => user,
    }
}

fn pawnio_present() -> bool {
    run(&sys32("sc.exe"), &["query", "PawnIO"]) == Some(0)
}

fn stop_app() {
    // Сначала пробуем мягко закрыть оверлей и настройки (чтобы убрать иконку в трее и остановить ETW-сессию)
    let mut graceful = false;
    unsafe {
        let mut waited = false;
        if let Ok(hwnd) = FindWindowW(w!("GlassHUD.Overlay"), PCWSTR::null()) {
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            waited = true;
        }
        if let Ok(hwnd) = FindWindowW(w!("GlassHUD.Settings"), PCWSTR::null()) {
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            waited = true;
        }
        if waited {
            for _ in 0..12 {
                std::thread::sleep(Duration::from_millis(100));
                if FindWindowW(w!("GlassHUD.Overlay"), PCWSTR::null()).is_err()
                    && FindWindowW(w!("GlassHUD.Settings"), PCWSTR::null()).is_err()
                {
                    graceful = true;
                    break;
                }
            }
        }
    }
    if !graceful {
        let _ = run(&sys32("schtasks.exe"), &["/End", "/TN", "GlassHUD"]);
        let _ = run(&sys32("taskkill.exe"), &["/IM", "glasshud_top.exe", "/F"]);
        let _ = run(&sys32("taskkill.exe"), &["/IM", "glasshud.exe", "/F"]);
        std::thread::sleep(Duration::from_millis(800));
    } else {
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn write_retry(path: &std::path::Path, data: &[u8]) -> Result<(), String> {
    let mut last = None;
    for _ in 0..10 {
        match std::fs::write(path, data) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last = Some(e);
                std::thread::sleep(Duration::from_millis(500));
            }
        }
    }
    Err(format!("Не удалось записать {}: {}", path.display(), last.map(|e| e.to_string()).unwrap_or_default()))
}

fn reg_add(key: &str, name: &str, kind: &str, data: &str) {
    let _ = run(&sys32("reg.exe"), &["add", key, "/v", name, "/t", kind, "/d", data, "/f"]);
}

fn do_install(report: &dyn Fn(&str), launch_now: bool) -> Result<bool, String> {
    let dir = install_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("Не удалось создать {}: {e}", dir.display()))?;

    if !pawnio_present() {
        report("Устанавливаю драйвер PawnIO…");
        // Распаковываем внутри защищённой папки Program Files, чтобы исключить TOCTOU в %TEMP%
        let setup = dir.join(format!(".PawnIO_setup_{}.exe", std::process::id()));
        std::fs::write(&setup, PAWNIO).map_err(|e| format!("Не удалось распаковать драйвер: {e}"))?;
        let code = run(&setup.to_string_lossy(), &["-install"]);
        let _ = std::fs::remove_file(&setup);
        if !pawnio_present() {
            return Err(format!("Драйвер PawnIO не установился (код {code:?})"));
        }
    }

    report("Останавливаю запущенную копию…");
    stop_app();

    report("Копирую файлы…");
    let exe = dir.join("glasshud.exe");
    write_retry(&exe, APP)?;
    write_retry(&dir.join("glasshud_top.exe"), TOP)?;

    report("Добавляю сертификат подписи GlassHUD…");
    if let Err(e) = install_cert(CERT) {
        report(&format!("Предупреждение: не удалось установить сертификат ({e})"));
    }
    let uninst = dir.join("uninstall.exe");
    if let Ok(me) = std::env::current_exe() {
        if !me.to_string_lossy().eq_ignore_ascii_case(&uninst.to_string_lossy()) {
            if let Ok(bytes) = std::fs::read(&me) {
                let _ = write_retry(&uninst, &bytes);
            }
        }
    }

    report("Настраиваю автозапуск…");
    let exe_s = exe.to_string_lossy().to_string();
    let task_ok = run(&exe_s, &["--autostart-on", &user_name()]) == Some(0);
    if task_ok {
        let _ = run(&sys32("reg.exe"), &["delete", RUN_KEY_MACHINE, "/v", "GlassHUD", "/f"]);
    } else {
        reg_add(RUN_KEY_MACHINE, "GlassHUD", "REG_SZ", &format!("\"{exe_s}\""));
    }

    report("Регистрирую программу в Windows…");
    let uninstall = dir.join("uninstall.exe").to_string_lossy().to_string();
    reg_add(UNINSTALL_KEY, "DisplayName", "REG_SZ", "GlassHUD");
    reg_add(UNINSTALL_KEY, "DisplayVersion", "REG_SZ", VERSION);
    reg_add(UNINSTALL_KEY, "Publisher", "REG_SZ", "GlassHUD");
    reg_add(UNINSTALL_KEY, "InstallLocation", "REG_SZ", &dir.to_string_lossy());
    reg_add(UNINSTALL_KEY, "DisplayIcon", "REG_SZ", &exe_s);
    reg_add(UNINSTALL_KEY, "UninstallString", "REG_SZ", &format!("\"{uninstall}\" --uninstall"));
    reg_add(UNINSTALL_KEY, "NoModify", "REG_DWORD", "1");
    reg_add(UNINSTALL_KEY, "NoRepair", "REG_DWORD", "1");

    create_shortcut(&shortcut_path(), &exe_s);

    if launch_now {
        report("Запускаю GlassHUD…");
        launch_app(task_ok);
    }
    Ok(task_ok)
}

fn do_uninstall(report: &dyn Fn(&str), wipe_settings: bool) -> Result<(), String> {
    report("Останавливаю GlassHUD…");
    stop_app();

    report("Удаляю автозапуск и записи в реестре…");
    let reg = sys32("reg.exe");
    let _ = run(&sys32("schtasks.exe"), &["/Delete", "/TN", "GlassHUD", "/F"]);
    let _ = run(&reg, &["delete", RUN_KEY_USER, "/v", "GlassHUD", "/f"]);
    let _ = run(&reg, &["delete", RUN_KEY_MACHINE, "/v", "GlassHUD", "/f"]);
    let _ = run(&reg, &["delete", UNINSTALL_KEY, "/f"]);
    remove_cert();
    let _ = std::fs::remove_file(shortcut_path());

    report("Удаляю файлы…");
    let dir = install_dir();
    let _ = std::fs::remove_file(dir.join("glasshud.exe"));
    let _ = std::fs::remove_file(dir.join("glasshud_top.exe"));
    let uninst = dir.join("uninstall.exe");
    if std::fs::remove_file(&uninst).is_err() {
        let uw = wide(&uninst.to_string_lossy());
        unsafe {
            let _ = MoveFileExW(PCWSTR(uw.as_ptr()), PCWSTR::null(), MOVEFILE_DELAY_UNTIL_REBOOT);
        }
    }
    if std::fs::remove_dir(&dir).is_err() {
        let dw = wide(&dir.to_string_lossy());
        unsafe {
            let _ = MoveFileExW(PCWSTR(dw.as_ptr()), PCWSTR::null(), MOVEFILE_DELAY_UNTIL_REBOOT);
        }
    }

    if wipe_settings {
        if let Ok(appdata) = std::env::var("APPDATA") {
            let _ = std::fs::remove_dir_all(PathBuf::from(appdata).join("GlassHUD"));
        }
    }
    Ok(())
}

const WIDTH: f32 = 460.0;
const HEIGHT: f32 = 330.0;
const TIMER_ANIM: usize = 1;
const WM_MOUSELEAVE_: u32 = 0x02A3;

const ACCENT: [f32; 4] = [0.36, 0.55, 1.0, 1.0];
const TEXT: [f32; 4] = [0.95, 0.95, 0.97, 1.0];

#[derive(Clone, Copy, PartialEq)]
enum Btn {
    Primary,
    Secondary,
    Wipe,
}

struct Fonts {
    title: IDWriteTextFormat,
    sub: IDWriteTextFormat,
    body: IDWriteTextFormat,
    btn: IDWriteTextFormat,
    status_lead: IDWriteTextFormat,
}

struct Ui {
    hwnd: HWND,
    uninstall: bool,
    working: bool,
    done: bool,
    ok: bool,
    wipe: bool,
    desc: String,
    status: String,
    factory: ID2D1Factory,
    fonts: Fonts,
    rt: Option<ID2D1HwndRenderTarget>,
    brush: Option<ID2D1SolidColorBrush>,
    hits: Vec<(Btn, D2D_RECT_F)>,
    hover: Option<Btn>,
    press: Option<Btn>,
    tracking: bool,
    phase: f32,
    veil: f32,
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

fn pt(x: f32, y: f32) -> windows_numerics::Vector2 {
    windows_numerics::Vector2 { X: x, Y: y }
}

fn rgba(c: [f32; 4], a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r: c[0], g: c[1], b: c[2], a: c[3] * a }
}

const WHITE: [f32; 4] = [1.0, 1.0, 1.0, 1.0];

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

fn setup_glass(hwnd: HWND) -> f32 {
    unsafe {
        let dark: BOOL = true.into();
        let _ = DwmSetWindowAttribute(hwnd, DWMWINDOWATTRIBUTE(20), &dark as *const _ as *const c_void, 4);
        let margins = MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 };
        let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
        let backdrop: i32 = 3;
        if DwmSetWindowAttribute(hwnd, DWMWINDOWATTRIBUTE(38), &backdrop as *const _ as *const c_void, 4).is_ok() {
            return 0.42;
        }
        let Ok(user32) = GetModuleHandleW(w!("user32.dll")) else { return 0.96 };
        let Some(f) = GetProcAddress(user32, s!("SetWindowCompositionAttribute")) else { return 0.96 };
        let f: SetWca = std::mem::transmute(f);
        let mut policy = AccentPolicy { state: 4, flags: 2, color: 0x9918_1410, anim: 0 };
        let mut data = CompositionData {
            attrib: 19,
            data: &mut policy as *mut _ as *mut c_void,
            size: std::mem::size_of::<AccentPolicy>(),
        };
        if f(hwnd, &mut data).as_bool() {
            0.25
        } else {
            0.96
        }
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

fn make_fonts(dw: &IDWriteFactory) -> Option<Fonts> {
    let family = if has_font(dw, w!("Segoe UI Variable Text")) {
        w!("Segoe UI Variable Text")
    } else {
        w!("Segoe UI")
    };
    let mk = |size: f32, weight: DWRITE_FONT_WEIGHT, align: DWRITE_TEXT_ALIGNMENT, wrap: bool| -> Option<IDWriteTextFormat> {
        unsafe {
            let f = dw
                .CreateTextFormat(
                    family,
                    None,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!("ru-ru"),
                )
                .ok()?;
            let _ = f.SetTextAlignment(align);
            if wrap {
                let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR);
                let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
            } else {
                let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            }
            Some(f)
        }
    };
    Some(Fonts {
        title: mk(20.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING, false)?,
        sub: mk(12.5, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_LEADING, false)?,
        body: mk(13.0, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_LEADING, true)?,
        btn: mk(13.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_CENTER, false)?,
        status_lead: mk(13.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING, false)?,
    })
}

impl Ui {
    fn scale(&self) -> f32 {
        unsafe { GetDpiForWindow(self.hwnd) }.max(96) as f32 / 96.0
    }

    fn invalidate(&self) {
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    fn ensure_rt(&mut self) -> bool {
        if self.rt.is_some() {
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
            self.brush = rt.CreateSolidColorBrush(&rgba(WHITE, 1.0), None).ok();
            self.rt = Some(rt);
        }
        self.brush.is_some()
    }

    fn fill(&self, r: D2D_RECT_F, rad: f32, c: D2D1_COLOR_F) {
        let (Some(rt), Some(b)) = (self.rt.as_ref(), self.brush.as_ref()) else { return };
        unsafe {
            b.SetColor(&c);
            rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r, radiusX: rad, radiusY: rad }, b);
        }
    }

    fn stroke(&self, r: D2D_RECT_F, rad: f32, c: D2D1_COLOR_F, width: f32) {
        let (Some(rt), Some(b)) = (self.rt.as_ref(), self.brush.as_ref()) else { return };
        let h = width / 2.0;
        unsafe {
            b.SetColor(&c);
            rt.DrawRoundedRectangle(
                &D2D1_ROUNDED_RECT { rect: rect(r.left + h, r.top + h, r.right - h, r.bottom - h), radiusX: rad, radiusY: rad },
                b,
                width,
                None,
            );
        }
    }

    fn line(&self, a: (f32, f32), z: (f32, f32), c: D2D1_COLOR_F, width: f32) {
        let (Some(rt), Some(b)) = (self.rt.as_ref(), self.brush.as_ref()) else { return };
        unsafe {
            b.SetColor(&c);
            rt.DrawLine(pt(a.0, a.1), pt(z.0, z.1), b, width, None);
        }
    }

    fn text(&self, s: &str, f: &IDWriteTextFormat, r: D2D_RECT_F, c: D2D1_COLOR_F) {
        let (Some(rt), Some(b)) = (self.rt.as_ref(), self.brush.as_ref()) else { return };
        let t: Vec<u16> = s.encode_utf16().collect();
        unsafe {
            b.SetColor(&c);
            rt.DrawText(&t, f, &r, b, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
        }
    }

    fn button(&mut self, which: Btn, r: D2D_RECT_F, label: &str, primary: bool, enabled: bool) {
        let hot = enabled && self.hover == Some(which);
        let pressed = enabled && self.press == Some(which);
        if primary {
            let a = if !enabled { 0.35 } else if pressed { 0.8 } else if hot { 1.0 } else { 0.9 };
            self.fill(r, 8.0, rgba(ACCENT, a));
        } else {
            self.fill(r, 8.0, rgba(WHITE, if pressed { 0.05 } else if hot { 0.12 } else { 0.07 }));
            self.stroke(r, 8.0, rgba(WHITE, 0.08), 1.0);
        }
        self.text(label, &self.fonts.btn, r, rgba(TEXT, if enabled { 1.0 } else { 0.5 }));
        if enabled {
            self.hits.push((which, r));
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
        self.fill(rect(-20.0, -20.0, WIDTH + 20.0, HEIGHT + 20.0), 0.0, D2D1_COLOR_F { r: 0.05, g: 0.055, b: 0.07, a: self.veil });

        let badge = rect(28.0, 24.0, 72.0, 68.0);
        self.fill(badge, 12.0, rgba(ACCENT, 1.0));
        for (bx, top) in [(38.5, 49.0), (47.5, 41.0), (56.5, 34.0)] {
            self.fill(rect(bx, top, bx + 6.0, 59.0), 1.5, rgba(WHITE, 1.0));
        }
        self.text(&format!("GlassHUD {VERSION}"), &self.fonts.title, rect(86.0, 24.0, WIDTH - 24.0, 48.0), rgba(TEXT, 1.0));
        let sub = if self.uninstall { "Удаление программы" } else { "Установка оверлея" };
        self.text(sub, &self.fonts.sub, rect(86.0, 47.0, WIDTH - 24.0, 68.0), rgba(WHITE, 0.5));

        let card = rect(20.0, 86.0, WIDTH - 20.0, 244.0);
        self.fill(card, 12.0, rgba(WHITE, 0.045));
        self.stroke(card, 12.0, rgba(WHITE, 0.075), 1.0);
        let desc_color = if self.done && !self.ok { [1.0, 0.55, 0.5, 1.0] } else { WHITE };
        let desc = self.desc.clone();
        self.text(&desc, &self.fonts.body, rect(36.0, 100.0, WIDTH - 36.0, 236.0), rgba(desc_color, 0.88));

        let y = 258.0;
        if self.working {
            let status = self.status.clone();
            self.text(&status, &self.fonts.sub, rect(24.0, y - 4.0, WIDTH - 24.0, y + 16.0), rgba(WHITE, 0.7));
            let bar = rect(24.0, y + 22.0, WIDTH - 24.0, y + 26.0);
            self.fill(bar, 2.0, rgba(WHITE, 0.12));
            let span = bar.right - bar.left;
            let seg = span * 0.3;
            let x = bar.left - seg + (span + seg) * self.phase;
            self.fill(rect(x.max(bar.left), bar.top, (x + seg).min(bar.right), bar.bottom), 2.0, rgba(ACCENT, 1.0));
        } else if self.done {
            if self.ok && !self.uninstall {
                self.button(
                    Btn::Secondary,
                    rect(WIDTH - 24.0 - 158.0 - 10.0 - 78.0, y + 14.0, WIDTH - 24.0 - 168.0, y + 48.0),
                    "Выйти",
                    false,
                    true,
                );
                self.button(Btn::Primary, rect(WIDTH - 24.0 - 158.0, y + 14.0, WIDTH - 24.0, y + 48.0), "Запустить и выйти", true, true);
            } else {
                self.button(Btn::Primary, rect(WIDTH - 24.0 - 130.0, y + 14.0, WIDTH - 24.0, y + 48.0), "Закрыть", true, true);
            }
            let mark = if self.ok { "✓  Готово" } else { "Ошибка" };
            self.text(
                mark,
                &self.fonts.status_lead,
                rect(24.0, y + 14.0, 176.0, y + 48.0),
                rgba(if self.ok { [0.45, 0.88, 0.55, 1.0] } else { [1.0, 0.5, 0.45, 1.0] }, 1.0),
            );
        } else {
            if self.uninstall {
                let area = rect(18.0, y + 14.0, 230.0, y + 48.0);
                if self.hover == Some(Btn::Wipe) {
                    self.fill(area, 7.0, rgba(WHITE, 0.05));
                }
                let b = rect(26.0, y + 23.0, 42.0, y + 39.0);
                if self.wipe {
                    self.fill(b, 4.5, rgba(ACCENT, 1.0));
                    self.line((29.5, y + 31.2), (32.8, y + 34.4), rgba(WHITE, 1.0), 1.8);
                    self.line((32.8, y + 34.4), (38.8, y + 27.6), rgba(WHITE, 1.0), 1.8);
                } else {
                    self.stroke(b, 4.5, rgba(WHITE, 0.35), 1.3);
                }
                self.text("Удалить и мои настройки", &self.fonts.sub, rect(50.0, y + 14.0, 230.0, y + 48.0), rgba(WHITE, 0.85));
                self.hits.push((Btn::Wipe, area));
            }
            self.button(Btn::Secondary, rect(WIDTH - 24.0 - 130.0 - 10.0 - 96.0, y + 14.0, WIDTH - 24.0 - 140.0, y + 48.0), "Отмена", false, true);
            let label = if self.uninstall { "Удалить" } else { "Установить" };
            self.button(Btn::Primary, rect(WIDTH - 24.0 - 130.0, y + 14.0, WIDTH - 24.0, y + 48.0), label, true, true);
        }

        if unsafe { rt.EndDraw(None, None) }.is_err() {
            self.rt = None;
            self.brush = None;
        }
    }

    fn to_dip(&self, lp: LPARAM) -> (f32, f32) {
        let s = self.scale();
        ((lp.0 & 0xFFFF) as i16 as f32 / s, ((lp.0 >> 16) & 0xFFFF) as i16 as f32 / s)
    }

    fn hit(&self, lp: LPARAM) -> Option<Btn> {
        let (x, y) = self.to_dip(lp);
        self.hits.iter().find(|(_, r)| x >= r.left && x < r.right && y >= r.top && y < r.bottom).map(|(b, _)| *b)
    }
}

enum Action {
    Start,
    LaunchAndClose,
    Close,
}

fn start_work(hwnd: HWND) {
    let Some((uninstall, wipe)) = with_ui(|u| {
        u.working = true;
        u.status = "Подготовка…".into();
        u.invalidate();
        (u.uninstall, u.wipe)
    }) else {
        return;
    };
    unsafe {
        SetTimer(Some(hwnd), TIMER_ANIM, 16, None);
    }
    let h = hwnd.0 as isize;
    std::thread::spawn(move || {
        let target = HWND(h as *mut c_void);
        let report = |s: &str| {
            if let Ok(mut g) = STATUS.lock() {
                *g = s.to_string();
            }
            unsafe {
                let _ = PostMessageW(Some(target), WM_STATUS, WPARAM(0), LPARAM(0));
            }
        };
        let result = if uninstall {
            do_uninstall(&report, wipe).map(|()| false)
        } else {
            do_install(&report, false)
        };
        let (ok, text) = match result {
            Ok(_) if uninstall => (true, "GlassHUD удалён.\n\nДрайвер PawnIO остался в системе: им могут пользоваться другие программы.".to_string()),
            Ok(task_ok) => {
                TASK_OK.store(task_ok, Ordering::Relaxed);
                (
                    true,
                    "GlassHUD установлен.\n\nНажми «Запустить и выйти» — оверлей сразу появится на экране. Настройки и режим «Только в играх» — правый клик по значку в трее.".to_string(),
                )
            }
            Err(e) => (false, format!("Что-то пошло не так.\n\n{e}")),
        };
        if let Ok(mut g) = STATUS.lock() {
            *g = text;
        }
        unsafe {
            let _ = PostMessageW(Some(target), WM_FINISHED, WPARAM(ok as usize), LPARAM(0));
        }
    });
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
            with_ui(|u| {
                if let Some(rt) = u.rt.as_ref() {
                    let mut rc = RECT::default();
                    let _ = GetClientRect(hwnd, &mut rc);
                    let _ = rt.Resize(&D2D_SIZE_U { width: (rc.right - rc.left).max(1) as u32, height: (rc.bottom - rc.top).max(1) as u32 });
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
                    let mut rc = RECT::default();
                    let _ = GetClientRect(hwnd, &mut rc);
                    let _ = rt.Resize(&D2D_SIZE_U { width: (rc.right - rc.left).max(1) as u32, height: (rc.bottom - rc.top).max(1) as u32 });
                }
                u.invalidate();
            });
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            with_ui(|u| {
                if !u.tracking {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                    u.tracking = true;
                }
                let h = u.hit(lp);
                if h != u.hover {
                    u.hover = h;
                    u.invalidate();
                }
            });
            LRESULT(0)
        }
        WM_MOUSELEAVE_ => {
            with_ui(|u| {
                u.tracking = false;
                u.hover = None;
                u.invalidate();
            });
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            with_ui(|u| {
                u.press = u.hit(lp);
                u.invalidate();
            });
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let action = with_ui(|u| {
                let p = u.press.take();
                let h = u.hit(lp);
                u.invalidate();
                if p.is_none() || p != h {
                    return None;
                }
                match h? {
                    Btn::Wipe => {
                        u.wipe = !u.wipe;
                        None
                    }
                    Btn::Primary if u.done && u.ok && !u.uninstall => Some(Action::LaunchAndClose),
                    Btn::Primary if u.done => Some(Action::Close),
                    Btn::Primary if !u.working => Some(Action::Start),
                    Btn::Secondary if u.done || !u.working => Some(Action::Close),
                    _ => None,
                }
            })
            .flatten();
            match action {
                Some(Action::Start) => start_work(hwnd),
                Some(Action::LaunchAndClose) => {
                    launch_app(TASK_OK.load(Ordering::Relaxed));
                    let _ = DestroyWindow(hwnd);
                }
                Some(Action::Close) => {
                    let _ = DestroyWindow(hwnd);
                }
                None => {}
            }
            LRESULT(0)
        }
        WM_SETCURSOR => {
            if with_ui(|u| u.hover.is_some()).unwrap_or(false) && (lp.0 & 0xFFFF) as u32 == HTCLIENT {
                if let Ok(c) = LoadCursorW(None, IDC_HAND) {
                    SetCursor(Some(c));
                }
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_KEYDOWN => {
            let action = with_ui(|u| match wp.0 as u32 {
                0x0D if u.done && u.ok && !u.uninstall => Some(Action::LaunchAndClose),
                0x0D if u.done => Some(Action::Close),
                0x0D if !u.working => Some(Action::Start),
                0x1B if u.done || !u.working => Some(Action::Close),
                _ => None,
            })
            .flatten();
            match action {
                Some(Action::Start) => start_work(hwnd),
                Some(Action::LaunchAndClose) => {
                    launch_app(TASK_OK.load(Ordering::Relaxed));
                    let _ = DestroyWindow(hwnd);
                }
                Some(Action::Close) => {
                    let _ = DestroyWindow(hwnd);
                }
                None => {}
            }
            LRESULT(0)
        }
        WM_TIMER => {
            with_ui(|u| {
                u.phase = (u.phase + 0.012) % 1.0;
                u.invalidate();
            });
            LRESULT(0)
        }
        WM_STATUS => {
            let text = STATUS.lock().map(|g| g.clone()).unwrap_or_default();
            with_ui(|u| {
                u.status = text;
                u.invalidate();
            });
            LRESULT(0)
        }
        WM_FINISHED => {
            let _ = KillTimer(Some(hwnd), TIMER_ANIM);
            let text = STATUS.lock().map(|g| g.clone()).unwrap_or_default();
            with_ui(|u| {
                u.working = false;
                u.done = true;
                u.ok = wp.0 != 0;
                u.desc = text;
                u.hover = None;
                u.invalidate();
            });
            LRESULT(0)
        }
        WM_CLOSE => {
            if !with_ui(|u| u.working).unwrap_or(false) {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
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

fn gui_err(msg: PCWSTR) {
    unsafe {
        let _ = MessageBoxW(None, msg, w!("GlassHUD Setup"), MB_OK | MB_ICONERROR);
    }
}

fn gui(uninstall: bool) {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
            .or_else(|_| SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_SYSTEM_AWARE));
        let Ok(factory) = D2D1CreateFactory::<ID2D1Factory>(D2D1_FACTORY_TYPE_SINGLE_THREADED, None) else {
            gui_err(w!("Не удалось инициализировать Direct2D."));
            return;
        };
        let Ok(dw) = DWriteCreateFactory::<IDWriteFactory>(DWRITE_FACTORY_TYPE_SHARED) else {
            gui_err(w!("Не удалось инициализировать DirectWrite."));
            return;
        };
        let Some(fonts) = make_fonts(&dw) else {
            gui_err(w!("Не удалось загрузить шрифты интерфейса."));
            return;
        };
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let class = w!("GlassHUD.Setup");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: class,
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
        let title = if uninstall { w!("Удаление GlassHUD") } else { w!("Установка GlassHUD") };
        let Ok(hwnd) = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            title,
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
            gui_err(w!("Не удалось создать окно установщика."));
            return;
        };
        let veil = setup_glass(hwnd);
        let desc = if uninstall {
            "GlassHUD будет удалён с этого компьютера.\n\nДрайвер PawnIO останется в системе: им могут пользоваться другие программы. Удалить его можно в «Параметры → Приложения»."
        } else {
            "Лёгкий оверлей FPS, температур и частот процессора и видеокарты.\n\n•  драйвер PawnIO — температура процессора\n•  программа в Program Files и автозапуск\n•  ярлык в меню «Пуск»\n•  сертификат подписи — для показа поверх игр"
        };
        UI.with(|u| {
            *u.borrow_mut() = Some(Ui {
                hwnd,
                uninstall,
                working: false,
                done: false,
                ok: false,
                wipe: false,
                desc: desc.to_string(),
                status: String::new(),
                factory,
                fonts,
                rt: None,
                brush: None,
                hits: Vec::new(),
                hover: None,
                press: None,
                tracking: false,
                phase: 0.0,
                veil,
            })
        });
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

fn main() {
    unsafe {
        let _ = SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);
    }
    let args: Vec<String> = std::env::args().skip(1).map(|a| a.to_ascii_lowercase()).collect();
    let has = |names: &[&str]| args.iter().any(|a| names.contains(&a.as_str()));
    let by_name = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_stem().map(|s| s.to_string_lossy().to_ascii_lowercase()))
        .is_some_and(|s| s == "uninstall");
    let uninstall = has(&["--uninstall", "/uninstall"]) || by_name;
    let silent = has(&["/s", "--silent", "/silent"]);

    if silent {
        let log_dir = install_dir();
        if !uninstall {
            let _ = std::fs::create_dir_all(&log_dir);
        }
        let log = log_dir.join("setup.log");
        let steps = Mutex::new(Vec::<String>::new());
        let report = |s: &str| steps.lock().unwrap_or_else(|e| e.into_inner()).push(s.to_string());
        let result = if uninstall {
            do_uninstall(&report, has(&["/wipe", "--wipe"]))
        } else {
            do_install(&report, true).map(|_| ())
        };
        let mut text = steps.lock().unwrap_or_else(|e| e.into_inner()).join("\r\n");
        match &result {
            Ok(()) => text.push_str("\r\nOK\r\n"),
            Err(e) => text.push_str(&format!("\r\nОШИБКА: {e}\r\n")),
        }
        if !uninstall {
            let _ = std::fs::write(log, text);
        }
        std::process::exit(if result.is_ok() { 0 } else { 1 });
    }
    gui(uninstall);
}
