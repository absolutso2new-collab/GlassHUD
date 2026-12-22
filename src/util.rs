use std::ffi::c_void;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use windows::core::{w, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, HANDLE, LPARAM, WAIT_ABANDONED,
    WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::Security::{
    DuplicateTokenEx, GetTokenInformation, SecurityImpersonation, TokenElevation, TokenPrimary, TOKEN_ASSIGN_PRIMARY,
    TOKEN_DUPLICATE, TOKEN_ELEVATION, TOKEN_QUERY,
};
use windows::Win32::System::LibraryLoader::{SetDefaultDllDirectories, LOAD_LIBRARY_SEARCH_SYSTEM32};
use windows::Win32::System::Threading::{
    CreateMutexW, CreateProcessWithTokenW, GetCurrentProcess, GetExitCodeProcess, OpenProcess, OpenProcessToken,
    ReleaseMutex, WaitForSingleObject, LOGON_WITH_PROFILE, PROCESS_CREATION_FLAGS, PROCESS_INFORMATION,
    PROCESS_QUERY_LIMITED_INFORMATION, STARTUPINFOW,
};
use windows::Win32::UI::Shell::{ShellExecuteExW, ShellExecuteW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, GetShellWindow, GetWindowThreadProcessId, PostMessageW, SW_HIDE, SW_SHOWNORMAL, WM_APP,
};

pub const WM_APP_REVEAL: u32 = WM_APP + 3;
pub const WM_APP_SUSPEND_HK: u32 = WM_APP + 4;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Ограничивает поиск DLL каталогом System32, защищая от DLL Hijacking.
pub fn harden_dll_search() {
    unsafe {
        let _ = SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);
    }
}

/// Возвращает абсолютный путь к системной утилите в %SystemRoot%\System32.
pub fn sys32(name: &str) -> String {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    PathBuf::from(root).join("System32").join(name).to_string_lossy().into_owned()
}

/// Безопасно экранирует аргумент командной строки Windows (правила CommandLineToArgvW).
pub fn quote_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.chars().any(|c| c == ' ' || c == '\t' || c == '"') {
        return arg.to_string();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                for _ in 0..(backslashes * 2 + 1) {
                    out.push('\\');
                }
                out.push('"');
                backslashes = 0;
            }
            _ => {
                for _ in 0..backslashes {
                    out.push('\\');
                }
                backslashes = 0;
                out.push(ch);
            }
        }
    }
    for _ in 0..(backslashes * 2) {
        out.push('\\');
    }
    out.push('"');
    out
}

pub fn set_boost(on: bool) {
    use windows::Win32::System::Threading::{
        ProcessPowerThrottling, SetPriorityClass, SetProcessInformation, BELOW_NORMAL_PRIORITY_CLASS,
        NORMAL_PRIORITY_CLASS, PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        PROCESS_POWER_THROTTLING_STATE,
    };
    unsafe {
        let me = GetCurrentProcess();
        let _ = SetPriorityClass(me, if on { NORMAL_PRIORITY_CLASS } else { BELOW_NORMAL_PRIORITY_CLASS });
        let eco = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
            StateMask: if on { 0 } else { PROCESS_POWER_THROTTLING_EXECUTION_SPEED },
        };
        let _ = SetProcessInformation(
            me,
            ProcessPowerThrottling,
            &eco as *const _ as *const c_void,
            std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        );
    }
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

const TOP_EXE: &str = "glasshud_top.exe";

fn is_top_exe(p: &std::path::Path) -> bool {
    p.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(TOP_EXE))
}

pub fn exe_path() -> String {
    let Ok(me) = std::env::current_exe() else { return String::new() };
    let main = if is_top_exe(&me) { me.with_file_name("glasshud.exe") } else { me.clone() };
    let p = if main.exists() { main } else { me };
    p.to_string_lossy().into_owned()
}

pub fn has_ui_access() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut v = 0u32;
        let mut len = 0u32;
        let ok = GetTokenInformation(
            token,
            windows::Win32::Security::TokenUIAccess,
            Some(&mut v as *mut _ as *mut c_void),
            4,
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok && v != 0
    }
}

pub fn handoff_to_top(args: &[String]) -> bool {
    if has_ui_access() {
        return false;
    }
    let Ok(me) = std::env::current_exe() else { return false };
    if is_top_exe(&me) {
        return false;
    }
    let top = me.with_file_name(TOP_EXE);
    if !top.exists() {
        return false;
    }
    let params = args.iter().map(|a| quote_arg(a)).collect::<Vec<_>>().join(" ");
    unsafe {
        let file = HSTRING::from(top.as_os_str());
        let params = HSTRING::from(params);
        let mut info = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS | windows::Win32::UI::Shell::SEE_MASK_FLAG_NO_UI,
            lpVerb: w!("open"),
            lpFile: PCWSTR(file.as_ptr()),
            lpParameters: PCWSTR(params.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        if ShellExecuteExW(&mut info).is_err() || info.hProcess.is_invalid() {
            return false;
        }
        let r = WaitForSingleObject(info.hProcess, 100);
        let mut code = 0u32;
        let _ = GetExitCodeProcess(info.hProcess, &mut code);
        let _ = CloseHandle(info.hProcess);
        r == windows::Win32::Foundation::WAIT_TIMEOUT || code == 0
    }
}

pub fn is_elevated() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elev = TOKEN_ELEVATION::default();
        let mut len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elev as *mut _ as *mut c_void),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok && elev.TokenIsElevated != 0
    }
}

pub fn reveal_running_instance() -> bool {
    unsafe {
        match windows::Win32::System::Threading::OpenMutexW(
            windows::Win32::System::Threading::SYNCHRONIZATION_SYNCHRONIZE,
            false,
            w!("Local\\GlassHUD.SingleInstance"),
        ) {
            Ok(h) => {
                let _ = CloseHandle(h);
            }
            Err(e) if e.code() == ERROR_ACCESS_DENIED.to_hresult() => {}
            Err(_) => return false,
        }
        if let Ok(hwnd) = FindWindowW(w!("GlassHUD.Overlay"), PCWSTR::null()) {
            let _ = PostMessageW(Some(hwnd), WM_APP_REVEAL, WPARAM(0), LPARAM(0));
        }
        true
    }
}

pub struct InstanceGuard(HANDLE);

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = ReleaseMutex(self.0);
                let _ = CloseHandle(self.0);
            }
        }
    }
}

pub fn single_instance(wait: bool) -> Option<InstanceGuard> {
    unsafe {
        let h = match CreateMutexW(None, true, w!("Local\\GlassHUD.SingleInstance")) {
            Ok(h) => h,
            Err(e) if e.code() == ERROR_ACCESS_DENIED.to_hresult() => {
                if let Ok(hwnd) = FindWindowW(w!("GlassHUD.Overlay"), PCWSTR::null()) {
                    let _ = PostMessageW(Some(hwnd), WM_APP_REVEAL, WPARAM(0), LPARAM(0));
                }
                return None;
            }
            Err(_) => return Some(InstanceGuard(HANDLE::default())),
        };
        if GetLastError() == ERROR_ALREADY_EXISTS {
            if !wait {
                let _ = CloseHandle(h);
                if let Ok(hwnd) = FindWindowW(w!("GlassHUD.Overlay"), PCWSTR::null()) {
                    let _ = PostMessageW(Some(hwnd), WM_APP_REVEAL, WPARAM(0), LPARAM(0));
                }
                return None;
            }
            let r = WaitForSingleObject(h, 10_000);
            if r != WAIT_OBJECT_0 && r != WAIT_ABANDONED {
                let _ = CloseHandle(h);
                return None;
            }
        }
        Some(InstanceGuard(h))
    }
}

/// Уведомляет окно оверлея о временной приостановке/возобновлении глобальных хоткеев (для окна настроек).
pub fn suspend_overlay_hotkeys(suspend: bool) {
    unsafe {
        if let Ok(hwnd) = FindWindowW(w!("GlassHUD.Overlay"), PCWSTR::null()) {
            let _ = PostMessageW(Some(hwnd), WM_APP_SUSPEND_HK, WPARAM(suspend as usize), LPARAM(0));
        }
    }
}

/// Запускает процесс от имени обычного пользователя (через токен Explorer), не передавая права администратора.
fn spawn_unelevated(program: &str, args: &str) -> bool {
    unsafe {
        let shell = GetShellWindow();
        if shell.is_invalid() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(shell, Some(&mut pid));
        if pid == 0 {
            return false;
        }
        let Ok(proc_h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return false };
        let mut tok = HANDLE::default();
        let ok_tok = OpenProcessToken(proc_h, TOKEN_DUPLICATE | TOKEN_QUERY, &mut tok).is_ok();
        let _ = CloseHandle(proc_h);
        if !ok_tok {
            return false;
        }
        let mut primary = HANDLE::default();
        let ok_dup = DuplicateTokenEx(
            tok,
            TOKEN_ASSIGN_PRIMARY | TOKEN_DUPLICATE | TOKEN_QUERY,
            None,
            SecurityImpersonation,
            TokenPrimary,
            &mut primary,
        )
        .is_ok();
        let _ = CloseHandle(tok);
        if !ok_dup {
            return false;
        }
        let cmd_str = if args.is_empty() {
            quote_arg(program)
        } else {
            format!("{} {args}", quote_arg(program))
        };
        let mut cmd = wide(&cmd_str);
        let app = HSTRING::from(program);
        let si = STARTUPINFOW { cb: std::mem::size_of::<STARTUPINFOW>() as u32, ..Default::default() };
        let mut pi = PROCESS_INFORMATION::default();
        let ok = CreateProcessWithTokenW(
            primary,
            LOGON_WITH_PROFILE,
            &app,
            Some(PWSTR(cmd.as_mut_ptr())),
            PROCESS_CREATION_FLAGS(0),
            None,
            PCWSTR::null(),
            &si,
            &mut pi,
        )
        .is_ok();
        let _ = CloseHandle(primary);
        if ok {
            let _ = CloseHandle(pi.hThread);
            let _ = CloseHandle(pi.hProcess);
        }
        ok
    }
}

pub fn shell_open(target: &str) {
    if is_elevated() {
        let explorer = {
            let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
            PathBuf::from(root).join("explorer.exe").to_string_lossy().into_owned()
        };
        if spawn_unelevated(&explorer, &quote_arg(target)) {
            return;
        }
    }
    unsafe {
        ShellExecuteW(None, w!("open"), &HSTRING::from(target), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
    }
}

pub fn launch_self(args: &str) {
    let exe = exe_path();
    if is_elevated() && spawn_unelevated(&exe, args) {
        return;
    }
    unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            &HSTRING::from(exe),
            &HSTRING::from(args),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

pub fn settings_open() -> bool {
    unsafe {
        match windows::Win32::System::Threading::OpenMutexW(
            windows::Win32::System::Threading::SYNCHRONIZATION_SYNCHRONIZE,
            false,
            w!("Local\\GlassHUD.Settings"),
        ) {
            Ok(h) => {
                let _ = CloseHandle(h);
                true
            }
            Err(e) if e.code() == ERROR_ACCESS_DENIED.to_hresult() => true,
            Err(_) => false,
        }
    }
}

pub fn run_hidden(program: &str, args: &[&str]) -> Option<i32> {
    Command::new(program)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()
        .and_then(|o| o.status.code())
}

pub fn run_elevated(args: &str, wait: bool) -> Option<u32> {
    unsafe {
        let file = HSTRING::from(exe_path());
        let params = HSTRING::from(args);
        let mut info = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS,
            lpVerb: w!("runas"),
            lpFile: PCWSTR(file.as_ptr()),
            lpParameters: PCWSTR(params.as_ptr()),
            nShow: if wait { SW_HIDE.0 } else { SW_SHOWNORMAL.0 },
            ..Default::default()
        };
        ShellExecuteExW(&mut info).ok()?;
        if info.hProcess.is_invalid() {
            return None;
        }
        let mut code = u32::MAX;
        if wait {
            if WaitForSingleObject(info.hProcess, 30_000) == windows::Win32::Foundation::WAIT_OBJECT_0 {
                let _ = GetExitCodeProcess(info.hProcess, &mut code);
            }
        } else {
            code = 0;
        }
        let _ = CloseHandle(info.hProcess);
        Some(code)
    }
}
