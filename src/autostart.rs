use std::path::PathBuf;
use windows::core::{w, PCWSTR};
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegGetValueW, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
    HKEY_LOCAL_MACHINE, KEY_SET_VALUE, REG_SZ, RRF_RT_REG_SZ,
};

use crate::util::{exe_path, is_elevated, quote_arg, run_elevated, run_hidden, sys32, wide};

const TASK: &str = "GlassHUD";
const RUN_SUBKEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const TASK_W: PCWSTR = w!("GlassHUD");

fn current_user() -> String {
    let user = std::env::var("USERNAME").unwrap_or_default();
    match std::env::var("USERDOMAIN") {
        Ok(d) if !d.is_empty() => format!("{d}\\{user}"),
        _ => user,
    }
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

pub fn task_exists() -> bool {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
    let file = std::path::Path::new(&root).join("System32").join("Tasks").join(TASK);
    match std::fs::metadata(&file) {
        Ok(_) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => run_hidden(&sys32("schtasks.exe"), &["/Query", "/TN", TASK]) == Some(0),
    }
}

fn reg_value_exists(root: HKEY) -> bool {
    let mut size = 0u32;
    unsafe { RegGetValueW(root, RUN_SUBKEY, TASK_W, RRF_RT_REG_SZ, None, None, Some(&mut size)).is_ok() }
}

fn run_key_exists() -> bool {
    reg_value_exists(HKEY_CURRENT_USER) || reg_value_exists(HKEY_LOCAL_MACHINE)
}

pub fn is_enabled() -> bool {
    task_exists() || run_key_exists()
}

pub fn run_task() -> bool {
    run_hidden(&sys32("schtasks.exe"), &["/Run", "/TN", TASK]) == Some(0)
}

/// Выбирает защищённый путь для временного XML (рядом с exe в Program Files, куда нет записи у обычных пользователей).
fn secure_temp_xml_path() -> PathBuf {
    let name = format!(".glasshud_task_{}.xml", std::process::id());
    if let Ok(me) = std::env::current_exe() {
        if let Some(dir) = me.parent() {
            return dir.join(&name);
        }
    }
    std::env::temp_dir().join(&name)
}

pub fn create_task(user: &str) -> bool {
    let user = xml_escape(user);
    let raw_exe = exe_path();
    let exe_cmd = if raw_exe.contains(' ') {
        format!("\"{raw_exe}\"")
    } else {
        raw_exe
    };
    let exe = xml_escape(&exe_cmd);
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>GlassHUD overlay</Description></RegistrationInfo>
  <Triggers>
    <LogonTrigger><Enabled>true</Enabled><UserId>{user}</UserId><Delay>PT5S</Delay></LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <UserId>{user}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>false</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <IdleSettings><StopOnIdleEnd>false</StopOnIdleEnd><RestartOnIdle>false</RestartOnIdle></IdleSettings>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <RunOnlyIfIdle>false</RunOnlyIfIdle>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>6</Priority>
  </Settings>
  <Actions Context="Author"><Exec><Command>{exe}</Command></Exec></Actions>
</Task>
"#
    );
    let mut bytes = Vec::with_capacity(2 + xml.len() * 2);
    bytes.extend_from_slice(&[0xFF, 0xFE]);
    for u in xml.encode_utf16() {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    let write_new = |p: &PathBuf| -> bool {
        use std::io::Write;
        let _ = std::fs::remove_file(p);
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(p)
            .and_then(|mut f| f.write_all(&bytes))
            .is_ok()
    };
    let mut file = secure_temp_xml_path();
    if !write_new(&file) {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        file = std::env::temp_dir().join(format!("glasshud_task_{}_{nanos}.xml", std::process::id()));
        if !write_new(&file) {
            return false;
        }
    }
    let f = file.to_string_lossy().into_owned();
    let ok = run_hidden(&sys32("schtasks.exe"), &["/Create", "/TN", TASK, "/XML", &f, "/F"]) == Some(0);
    let _ = std::fs::remove_file(file);
    if ok {
        delete_reg_value(HKEY_LOCAL_MACHINE);
    }
    ok
}

pub fn delete_task() -> bool {
    run_hidden(&sys32("schtasks.exe"), &["/Delete", "/TN", TASK, "/F"]) == Some(0)
}

fn set_run_key() -> bool {
    let value = wide(&format!("\"{}\"", exe_path()));
    unsafe {
        let mut h = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, RUN_SUBKEY, Some(0), KEY_SET_VALUE, &mut h).is_err() {
            return false;
        }
        let bytes = std::slice::from_raw_parts(value.as_ptr() as *const u8, value.len() * 2);
        let ok = RegSetValueExW(h, TASK_W, Some(0), REG_SZ, Some(bytes)).is_ok();
        let _ = RegCloseKey(h);
        ok
    }
}

fn delete_reg_value(root: HKEY) {
    unsafe {
        let mut h = HKEY::default();
        if RegOpenKeyExW(root, RUN_SUBKEY, Some(0), KEY_SET_VALUE, &mut h).is_ok() {
            let _ = RegDeleteValueW(h, TASK_W);
            let _ = RegCloseKey(h);
        }
    }
}

fn delete_run_key() {
    delete_reg_value(HKEY_CURRENT_USER);
    if is_elevated() {
        delete_reg_value(HKEY_LOCAL_MACHINE);
    }
}

pub fn delete_task_and_hklm() -> bool {
    delete_reg_value(HKEY_LOCAL_MACHINE);
    delete_task()
}

pub fn enable() -> bool {
    let user = current_user();
    let ok = if is_elevated() {
        create_task(&user)
    } else {
        run_elevated(&format!("--autostart-on {}", quote_arg(&user)), true) == Some(0)
    };
    if ok {
        delete_run_key();
        true
    } else {
        set_run_key()
    }
}

pub fn disable() {
    delete_run_key();
    if task_exists() || reg_value_exists(HKEY_LOCAL_MACHINE) {
        if is_elevated() {
            let _ = delete_task_and_hklm();
        } else {
            let _ = run_elevated("--autostart-off", true);
        }
    }
}
