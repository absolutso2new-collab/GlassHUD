#![windows_subsystem = "windows"]

mod autostart;
mod config;
mod fps;
mod overlay;
mod sensors;
mod settings;
mod tray;
mod util;
mod vendor;

use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, DPI_AWARENESS_CONTEXT_SYSTEM_AWARE,
};

const MAX_CRASH_LOG_BYTES: u64 = 256 * 1024;

fn init_dpi() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
            .or_else(|_| SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_SYSTEM_AWARE));
    }
}

fn main() {
    util::harden_dll_search();

    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(|s| s.as_str()) {
        Some("--autostart-on") => {
            let user = args.get(1).cloned().unwrap_or_default();
            std::process::exit(if autostart::create_task(&user) { 0 } else { 1 });
        }
        Some("--autostart-off") => {
            std::process::exit(if autostart::delete_task_and_hklm() { 0 } else { 1 });
        }
        Some("--settings") => {
            init_dpi();
            settings::run();
            return;
        }
        Some("--diag") => {
            let _ = std::fs::create_dir_all(config::dir());
            let mut out = format!(
                "v{} | elevated={} | uiAccess={}\n",
                env!("CARGO_PKG_VERSION"),
                util::is_elevated(),
                util::has_ui_access()
            );
            out.push_str(&sensors::diagnose());
            let _ = std::fs::write(config::dir().join("diag.txt"), out);
            return;
        }
        _ => {}
    }

    std::panic::set_hook(Box::new(|info| {
        fps::emergency_stop();
        let dir = config::dir();
        let _ = std::fs::create_dir_all(&dir);
        let log_path = dir.join("crash.log");
        if std::fs::metadata(&log_path).is_ok_and(|m| m.len() >= MAX_CRASH_LOG_BYTES) {
            let _ = std::fs::rename(&log_path, dir.join("crash.log.old"));
        }
        let when = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let line = format!("[{when}] v{} {info}\r\n", env!("CARGO_PKG_VERSION"));
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&log_path) {
            use std::io::Write;
            let _ = f.write_all(line.as_bytes());
        }
    }));

    if !args.iter().any(|a| a == "--no-top") && !args.iter().any(|a| a == "--restart") && util::reveal_running_instance() {
        return;
    }
    // Если запущено из ярлыка без прав админа, но задача планировщика есть — стартуем через неё (с правами для ETW FPS и без UAC).
    if !util::is_elevated()
        && !args.iter().any(|a| a == "--no-top" || a == "--no-task" || a == "--restart")
        && autostart::task_exists()
        && autostart::run_task()
    {
        return;
    }
    if !args.iter().any(|a| a == "--no-top") && util::handoff_to_top(&args) {
        return;
    }
    let restarting = args.iter().any(|a| a == "--restart");
    let Some(_instance_guard) = util::single_instance(restarting) else {
        return;
    };
    init_dpi();
    util::set_boost(false);

    let (cfg, err) = match config::load() {
        Ok(c) => (c, None),
        Err(e) => (config::Config::default(), Some(e)),
    };
    fps::start();
    overlay::run(cfg, err);
    fps::shutdown();
}
