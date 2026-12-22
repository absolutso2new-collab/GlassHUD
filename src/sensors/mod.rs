mod adl;
mod cpu;
mod mouse;
mod nvml;
mod pawnio;
mod vram;

use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::core::{BOOL, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, GetForegroundWindow, GetWindowLongW, GetWindowRect, GetWindowThreadProcessId, IsZoomed,
    PostMessageW, GWL_STYLE, WS_CAPTION,
};

use crate::fps;
use crate::vendor::{self, Vendor};

#[derive(Clone, Default, Debug)]
pub struct Snapshot {
    pub fps: Option<f32>,
    pub frametime: Option<f32>,
    pub low1: Option<f32>,
    pub frames: Vec<f32>,
    pub cpu_load: Option<f32>,
    pub cpu_clock: Option<f32>,
    pub cpu_temp: Option<f32>,
    pub cpu_power: Option<f32>,
    pub gpu_load: Option<f32>,
    pub gpu_clock: Option<f32>,
    pub gpu_temp: Option<f32>,
    pub gpu_hotspot: Option<f32>,
    pub gpu_mem_temp: Option<f32>,
    pub gpu_power: Option<f32>,
    pub gpu_fan: Option<f32>,
    pub vram_clock: Option<f32>,
    pub vram_used: Option<f32>,
    pub vram_total: Option<f32>,
    pub ram_used: Option<f32>,
    pub ram_total: Option<f32>,
    pub mouse_battery: Option<f32>,
    pub mouse_charging: bool,
}

impl Snapshot {
    pub fn copy_from(&mut self, src: &Snapshot) {
        self.fps = src.fps;
        self.frametime = src.frametime;
        self.low1 = src.low1;
        src.frames.clone_into(&mut self.frames);
        self.cpu_load = src.cpu_load;
        self.cpu_clock = src.cpu_clock;
        self.cpu_temp = src.cpu_temp;
        self.cpu_power = src.cpu_power;
        self.gpu_load = src.gpu_load;
        self.gpu_clock = src.gpu_clock;
        self.gpu_temp = src.gpu_temp;
        self.gpu_hotspot = src.gpu_hotspot;
        self.gpu_mem_temp = src.gpu_mem_temp;
        self.gpu_power = src.gpu_power;
        self.gpu_fan = src.gpu_fan;
        self.vram_clock = src.vram_clock;
        self.vram_used = src.vram_used;
        self.vram_total = src.vram_total;
        self.ram_used = src.ram_used;
        self.ram_total = src.ram_total;
        self.mouse_battery = src.mouse_battery;
        self.mouse_charging = src.mouse_charging;
    }

    pub fn get(&self, key: &str) -> Option<f32> {
        match key {
            "fps" => self.fps,
            "frametime" => self.frametime,
            "low1" => self.low1,
            "cpu_load" => self.cpu_load,
            "cpu_clock" => self.cpu_clock,
            "cpu_temp" => self.cpu_temp,
            "cpu_power" => self.cpu_power,
            "gpu_load" => self.gpu_load,
            "gpu_clock" => self.gpu_clock,
            "gpu_temp" => self.gpu_temp,
            "gpu_hotspot" => self.gpu_hotspot,
            "gpu_mem_temp" => self.gpu_mem_temp,
            "gpu_power" => self.gpu_power,
            "gpu_fan" => self.gpu_fan,
            "vram_clock" => self.vram_clock,
            "vram" => self.vram_used,
            "ram" => self.ram_used,
            "mouse_battery" => self.mouse_battery,
            _ => None,
        }
    }
}

enum Gpu {
    Amd(adl::Adl),
    Nvidia(nvml::Nvml),
}

impl Gpu {
    fn detect(log: &mut Vec<String>) -> Option<Gpu> {
        if vendor::gpu() == Vendor::Nvidia {
            nvml::Nvml::new().map(Gpu::Nvidia).or_else(|| adl::Adl::probe(log).map(Gpu::Amd))
        } else {
            adl::Adl::probe(log).map(Gpu::Amd).or_else(|| nvml::Nvml::new().map(Gpu::Nvidia))
        }
    }

    fn poll(&mut self, s: &mut Snapshot, need: u32) -> bool {
        match self {
            Gpu::Amd(a) => a.poll(s, need),
            Gpu::Nvidia(n) => n.poll(s, need),
        }
    }

    fn name(&self) -> &'static str {
        match self {
            Gpu::Amd(_) => "AMD (ADL)",
            Gpu::Nvidia(_) => "NVIDIA (NVML)",
        }
    }
}

pub fn diagnose() -> String {
    let mut log = Vec::new();
    let mut gpu = Gpu::detect(&mut log);
    log.push(format!("GPU: {}", gpu.as_ref().map_or("нет поддерживаемого драйвера", Gpu::name)));
    let mut cpu = cpu::Cpu::new();
    std::thread::sleep(Duration::from_millis(500));
    let mut s = Snapshot::default();
    cpu.poll(&mut s, true, true, true);
    if let Some(g) = gpu.as_mut() {
        let _ = g.poll(&mut s, u32::MAX);
    }
    if s.vram_used.is_none() {
        if let Some(mut v) = vram::Vram::new() {
            v.used_gb(&mut s);
        }
    }
    match pawnio::CpuSensor::new() {
        Ok(mut m) => {
            m.poll_clock(&mut s);
            let _ = m.poll(&mut s, true, true);
            std::thread::sleep(Duration::from_millis(500));
            m.poll_clock(&mut s);
            let _ = m.poll(&mut s, true, true);
            log.push(format!("PawnIO: cpu_clock {:?} cpu_temp {:?} cpu_power {:?}", s.cpu_clock, s.cpu_temp, s.cpu_power));
        }
        Err(e) => log.push(e),
    }
    log.push(mouse::MouseBattery::diagnose(&mut s));
    log.push(format!("{s:#?}"));
    log.join("\n")
}

pub const NEED_CPU_LOAD: u32 = 1;
pub const NEED_GPU: u32 = 2;
pub const NEED_CPU_TEMP: u32 = 4;
pub const NEED_FPS: u32 = 8;
pub const NEED_VRAM: u32 = 16;
pub const NEED_RAM: u32 = 32;
pub const NEED_LOW1: u32 = 64;
pub const NEED_CPU_CLOCK: u32 = 128;
pub const NEED_CPU_POWER: u32 = 256;
pub const NEED_GPU_LOAD: u32 = 512;
pub const NEED_GPU_CLOCK: u32 = 1024;
pub const NEED_GPU_TEMP: u32 = 2048;
pub const NEED_GPU_POWER: u32 = 4096;
pub const NEED_VRAM_CLOCK: u32 = 8192;
pub const NEED_MOUSE_BATTERY: u32 = 16384;
pub const NEED_GPU_EXTRA: u32 = 32768;

pub fn need_mask(items: &[String], graph: bool) -> u32 {
    let mut m = if graph { NEED_FPS } else { 0 };
    for k in items {
        m |= match k.as_str() {
            "fps" | "frametime" => NEED_FPS,
            "low1" => NEED_FPS | NEED_LOW1,
            "cpu_load" => NEED_CPU_LOAD,
            "cpu_clock" => NEED_CPU_CLOCK,
            "cpu_temp" => NEED_CPU_TEMP,
            "cpu_power" => NEED_CPU_POWER,
            "gpu_load" => NEED_GPU | NEED_GPU_LOAD,
            "gpu_clock" => NEED_GPU | NEED_GPU_CLOCK,
            "gpu_temp" => NEED_GPU | NEED_GPU_TEMP,
            "gpu_power" => NEED_GPU | NEED_GPU_POWER,
            "vram_clock" => NEED_GPU | NEED_VRAM_CLOCK,
            "gpu_hotspot" | "gpu_mem_temp" | "gpu_fan" => NEED_GPU | NEED_GPU_EXTRA,
            "-" => 0,
            "ram" => NEED_RAM,
            "vram" => NEED_GPU | NEED_VRAM,
            "mouse_battery" => NEED_MOUSE_BATTERY,
            _ => 0,
        };
    }
    m
}

#[derive(Default)]
pub struct GameRules {
    pub games: Vec<String>,
    pub not_games: Vec<String>,
}

pub struct Shared {
    pub snapshot: Mutex<Snapshot>,
    pub interval_ms: AtomicU32,
    pub paused: AtomicBool,
    pub stopping: AtomicBool,
    pub hwnd: AtomicIsize,
    pub want_graph: AtomicBool,
    pub need: AtomicU32,
    pub in_game: AtomicBool,
    pub only_games: AtomicBool,
    pub games_windowed: AtomicBool,
    pub debug: AtomicBool,
    pub preview: AtomicBool,
    pub rules: Mutex<GameRules>,
    pub wake_event: AtomicIsize,
    pub mouse_recheck: AtomicBool,
}

impl Shared {
    /// Немедленно будит поток датчиков при смене настроек, паузы или активного окна.
    pub fn wake(&self) {
        let raw = self.wake_event.load(Ordering::Relaxed);
        if raw != 0 {
            unsafe {
                let _ = windows::Win32::System::Threading::SetEvent(windows::Win32::Foundation::HANDLE(raw as *mut _));
            }
        }
    }
}

pub fn spawn(shared: Arc<Shared>, msg: u32) -> Option<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("sensors".into())
        .stack_size(512 * 1024)
        .spawn(move || run(shared, msg))
        .ok()
}

const NOT_GAMES: &[&str] = &[
    "explorer", "chrome", "msedge", "firefox", "opera", "opera_gx", "brave", "vivaldi", "browser", "iexplore",
    "yandexbrowser", "zen", "arc", "waterfox", "librewolf", "thorium", "floorp",
    "vlc", "mpc-hc64", "mpc-hc", "mpc-be64", "mpc-be", "potplayermini64", "potplayer", "wmplayer", "video.ui",
    "mpv", "kmplayer", "microsoft.photos", "microsoft.media.player", "stremio", "kodi", "plex",
    "obs64", "obs32", "discord", "telegram", "code", "claude", "steamwebhelper", "dwm",
    "searchhost", "startmenuexperiencehost", "shellexperiencehost", "lockapp", "applicationframehost",
    "photos", "powerpnt", "winword", "excel", "acrobat", "taskmgr", "ayugram", "kotatogram", "64gram", "materialgram",
    "forkgram", "unigram", "telegramdesktop", "whatsapp", "viber", "slack", "zoom", "teams", "ms-teams", "skype",
    "spotify", "yandex", "yandexmusic", "steam", "epicgameslauncher", "battle.net", "eadesktop", "ubisoftconnect",
    "galaxyclient", "playnite", "riotclientux", "wallpaper32", "wallpaper64",
    "notepad", "mspaint", "photoshop", "lightroom", "adobe premiere pro", "afterfx", "capcut", "resolve",
    "windowsterminal", "powershell", "cmd", "conhost", "msedgewebview2", "cursor", "antigravity",
    "imageglass", "irfanview", "xnviewmp", "honeyview", "nomacs", "faststone", "acdsee", "picasaphotoviewer",
    "dllhost", "aimp", "foobar2000", "musicbee", "glasshud", "glasshud_top", "glasshud_setup", "systemsettings",
    "textinputhost", "snippingtool", "screenclippinghost", "notepad++", "sublime_text", "devenv", "idea64", "rider64",
    "pycharm64", "clion64", "webstorm64", "notion", "obsidian", "figma", "qbittorrent", "7zfm", "winrar", "everything",
    "radeonsoftware", "amdrsserv", "nvidia app", "hwinfo64",
];

const CONFIRM_FPS: f32 = 15.0;

#[derive(PartialEq)]
enum Verdict {
    Listed,
    Candidate,
    No,
}

struct Foreground {
    hwnd: HWND,
    host_pid: u32,
    pid: u32,
    full: bool,
    exe: String,
}

fn covers_monitor(w: HWND) -> bool {
    unsafe {
        let style = GetWindowLongW(w, GWL_STYLE) as u32;
        let has_caption = (style & WS_CAPTION.0) == WS_CAPTION.0;
        if IsZoomed(w).as_bool() && has_caption {
            return false;
        }
        let mut r = RECT::default();
        if GetWindowRect(w, &mut r).is_err() {
            return false;
        }
        let mon = MonitorFromWindow(w, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() {
            return false;
        }
        let m = mi.rcMonitor;
        r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom
    }
}

/// Находит реальный PID дочернего UWP-приложения (Xbox Game Pass / Microsoft Store) внутри ApplicationFrameHost.
fn uwp_child_pid(host: HWND, host_pid: u32) -> Option<u32> {
    struct Search {
        host_pid: u32,
        found: u32,
    }
    unsafe extern "system" fn cb(child: HWND, lp: LPARAM) -> BOOL {
        let st = &mut *(lp.0 as *mut Search);
        let mut pid = 0u32;
        GetWindowThreadProcessId(child, Some(&mut pid));
        if pid != 0 && pid != st.host_pid {
            st.found = pid;
            return BOOL(0);
        }
        BOOL(1)
    }
    let mut st = Search { host_pid, found: 0 };
    unsafe {
        let _ = EnumChildWindows(Some(host), Some(cb), LPARAM(&mut st as *mut _ as isize));
    }
    (st.found != 0).then_some(st.found)
}

fn exe_name(pid: u32) -> String {
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return String::new() };
        let mut buf = [0u16; 520];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_FORMAT(0), PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(h);
        if !ok {
            return String::new();
        }
        let path = String::from_utf16_lossy(&buf[..(len as usize).min(buf.len())]).to_ascii_lowercase();
        let file = path.rsplit(['\\', '/']).next().unwrap_or("");
        file.strip_suffix(".exe").unwrap_or(file).to_string()
    }
}

fn foreground(own: u32, last: &mut Foreground) {
    unsafe {
        let w = GetForegroundWindow();
        if w.is_invalid() {
            last.full = false;
            return;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(w, Some(&mut pid));
        if pid == 0 || pid == own {
            return;
        }
        if w == last.hwnd && pid == last.host_pid && last.exe != "applicationframehost" {
            last.full = covers_monitor(w);
            return;
        }
        let host_pid = pid;
        let mut exe = if pid == last.pid && !last.exe.is_empty() {
            last.exe.clone()
        } else {
            exe_name(pid)
        };
        if exe == "applicationframehost" {
            if let Some(child_pid) = uwp_child_pid(w, pid) {
                pid = child_pid;
                exe = if pid == last.pid && !last.exe.is_empty() {
                    last.exe.clone()
                } else {
                    exe_name(pid)
                };
            }
        }
        last.hwnd = w;
        last.host_pid = host_pid;
        last.pid = pid;
        last.exe = exe;
        last.full = covers_monitor(w);
    }
}

fn is_game(fg: &Foreground, shared: &Shared) -> Verdict {
    if fg.pid == 0 {
        return Verdict::No;
    }
    if !fg.exe.is_empty() {
        if let Ok(r) = shared.rules.lock() {
            let listed = |list: &[String]| {
                list.iter()
                    .filter(|n| !n.trim().is_empty())
                    .any(|n| n.trim().trim_end_matches(".exe").eq_ignore_ascii_case(&fg.exe))
            };
            if listed(&r.games) {
                return Verdict::Listed;
            }
            if listed(&r.not_games) {
                return Verdict::No;
            }
        }
    }
    if NOT_GAMES.contains(&fg.exe.as_str()) {
        return Verdict::No;
    }
    if fg.full || shared.games_windowed.load(Ordering::Relaxed) {
        Verdict::Candidate
    } else {
        Verdict::No
    }
}

fn write_debug(fg: &Foreground, game: bool, s: &Snapshot) {
    let c = fps::source_counts(fg.pid);
    let text = format!(
        "активное окно: {} (pid {})\r\nна весь экран: {}\r\nсчитается игрой: {}\r\nсобытий за секунду: DXGI {} | D3D9 {} | DxgKrnl Present {} | Flip {} | PresentHistory {}\r\nfps {:?} | 1% low {:?}\r\nстатус счётчика: {:?}\r\n",
        fg.exe,
        fg.pid,
        fg.full,
        game,
        c[0],
        c[1],
        c[2],
        c[3],
        c[4],
        s.fps,
        s.low1,
        fps::status()
    );
    let log_dir = crate::config::dir().join("logs");
    let _ = std::fs::create_dir_all(&log_dir);
    let _ = std::fs::write(log_dir.join("debug.txt"), text);
}

fn sleep_or_wake(wake: isize, extra: Option<windows::Win32::Foundation::HANDLE>, ms: u32) {
    let mut handles = [windows::Win32::Foundation::HANDLE::default(); 2];
    let mut count = 0usize;
    if wake != 0 {
        handles[count] = windows::Win32::Foundation::HANDLE(wake as *mut _);
        count += 1;
    }
    if let Some(h) = extra {
        if !h.is_invalid() {
            handles[count] = h;
            count += 1;
        }
    }
    if count > 0 {
        unsafe {
            let _ = windows::Win32::System::Threading::WaitForMultipleObjects(&handles[..count], false, ms);
        }
    } else if ms != windows::Win32::System::Threading::INFINITE {
        std::thread::sleep(Duration::from_millis(ms as u64));
    } else {
        std::thread::sleep(Duration::from_millis(500));
    }
}

fn run(shared: Arc<Shared>, msg: u32) {
    let own = std::process::id();
    let mut fg = Foreground { hwnd: HWND::default(), host_pid: 0, pid: 0, full: false, exe: String::new() };
    let mut last_game: Option<Instant> = None;
    let mut idle = false;
    let mut cpu = cpu::Cpu::new();
    let mut gpu: Option<Gpu> = None;
    let mut gpu_fails: u8 = 0;
    let mut gpu_retry: Option<Instant> = None;
    let mut msr: Option<pawnio::CpuSensor> = None;
    let mut msr_tried = false;
    let mut msr_retry: Option<Instant> = None;
    let mut msr_fails: u8 = 0;
    let mut vram: Option<Option<vram::Vram>> = None;
    let mut mouse: Option<mouse::MouseBattery> = None;
    let mut confirmed: Option<(u32, String)> = None;
    let mut candidate_streak: Option<(u32, u8)> = None;
    let mut last_notified_game = false;
    let mut last_settings_open = false;

    loop {
        if shared.stopping.load(Ordering::Relaxed) {
            break;
        }
        let started = Instant::now();
        let wake = shared.wake_event.load(Ordering::Relaxed);
        let interval = shared.interval_ms.load(Ordering::Relaxed) as u64;
        if shared.paused.load(Ordering::Relaxed) {
            idle = true;
            let recheck = shared.mouse_recheck.swap(false, Ordering::Relaxed);
            if let Some(m) = mouse.as_mut() {
                if recheck {
                    m.invalidate_on_device_change();
                }
            }
            fps::set_capture(false, u32::MAX);
            sleep_or_wake(wake, None, windows::Win32::System::Threading::INFINITE);
            continue;
        }

        let need = shared.need.load(Ordering::Relaxed);
        let debug = shared.debug.load(Ordering::Relaxed);
        let only_games = shared.only_games.load(Ordering::Relaxed);
        let settings_now = only_games && crate::util::settings_open();
        let preview = shared.preview.load(Ordering::Relaxed) || settings_now;
        let hwnd = HWND(shared.hwnd.load(Ordering::Relaxed) as *mut _);
        foreground(own, &mut fg);

        let base_verdict = is_game(&fg, &shared);
        let want_graph = shared.want_graph.load(Ordering::Relaxed);
        let want_low1 = need & NEED_LOW1 != 0;
        fps::set_options(want_graph || want_low1, debug);
        // ETW-захват кадров включается только для игр (полноэкранных кандидатов или из списка games),
        // а в обычных программах (NOT_GAMES / оконный десктоп) провайдеры выключены и FPS не считается.
        let want_etw = match base_verdict {
            Verdict::Listed => need & NEED_FPS != 0,
            Verdict::Candidate => only_games || need & NEED_FPS != 0,
            Verdict::No => false,
        };
        let target_pid = if fg.pid != 0 { fg.pid } else { 0 };
        fps::set_capture(want_etw, if want_etw { target_pid } else { u32::MAX });

        let hist = if want_graph { 160 } else { 0 };
        let frames = if want_etw && fg.pid != 0 {
            fps::frames(fg.pid, hist, want_low1)
        } else {
            None
        };

        let verdict = match base_verdict {
            Verdict::Listed => Verdict::Listed,
            Verdict::Candidate if frames.is_some() => Verdict::Candidate,
            _ => Verdict::No,
        };
        let game = match verdict {
            Verdict::Listed => true,
            Verdict::No => {
                candidate_streak = None;
                false
            }
            Verdict::Candidate if confirmed.as_ref().is_some_and(|(p, e)| *p == fg.pid && *e == fg.exe) => true,
            Verdict::Candidate => {
                let high = frames.as_ref().is_some_and(|f| f.fps >= CONFIRM_FPS);
                if high {
                    let count = match candidate_streak {
                        Some((p, c)) if p == fg.pid => c.saturating_add(1),
                        _ => 1,
                    };
                    candidate_streak = Some((fg.pid, count));
                    if count >= 2 {
                        confirmed = Some((fg.pid, fg.exe.clone()));
                        true
                    } else {
                        false
                    }
                } else {
                    candidate_streak = None;
                    false
                }
            }
        };
        if game {
            last_game = Some(Instant::now());
        }
        let in_game = last_game.is_some_and(|t| t.elapsed() < Duration::from_secs(3));
        shared.in_game.store(in_game, Ordering::Relaxed);
        if only_games && !in_game && !preview {
            idle = true;
            let recheck = shared.mouse_recheck.swap(false, Ordering::Relaxed);
            if let Some(m) = mouse.as_mut() {
                if recheck {
                    m.invalidate_on_device_change();
                }
            }
            if debug {
                write_debug(&fg, game, &Snapshot::default());
            }
            if last_notified_game != in_game || last_settings_open != settings_now {
                last_notified_game = in_game;
                last_settings_open = settings_now;
                if !hwnd.is_invalid() {
                    unsafe {
                        let _ = PostMessageW(Some(hwnd), msg, WPARAM(0), LPARAM(0));
                    }
                }
            }
            sleep_or_wake(wake, None, 1000);
            continue;
        }
        last_notified_game = in_game;
        last_settings_open = settings_now;

        if idle {
            idle = false;
            cpu.prime();
            if let Some(m) = msr.as_mut() {
                m.reset();
                let mut dummy = Snapshot::default();
                if need & NEED_CPU_CLOCK != 0 {
                    m.poll_clock(&mut dummy);
                }
                if need & (NEED_CPU_TEMP | NEED_CPU_POWER) != 0 {
                    let _ = m.poll(&mut dummy, false, need & NEED_CPU_POWER != 0);
                }
            }
            sleep_or_wake(wake, None, 180);
            if shared.stopping.load(Ordering::Relaxed) {
                break;
            }
        }

        let mut s = Snapshot::default();
        let need_load = need & NEED_CPU_LOAD != 0;
        let need_clock = need & NEED_CPU_CLOCK != 0;
        let need_temp = need & NEED_CPU_TEMP != 0;
        let need_power = need & NEED_CPU_POWER != 0;
        let need_ram = need & NEED_RAM != 0;

        if need_clock || need_temp || need_power {
            if msr.is_none() && (!msr_tried || msr_retry.is_none_or(|t| t.elapsed() > Duration::from_secs(60))) {
                msr_tried = true;
                msr_retry = Some(Instant::now());
                msr = pawnio::CpuSensor::new().ok();
                msr_fails = 0;
            }
            if let Some(m) = msr.as_mut() {
                let mut ok = true;
                if need_clock {
                    ok &= m.poll_clock(&mut s);
                }
                if need_temp || need_power {
                    ok &= m.poll(&mut s, need_temp, need_power);
                }
                if ok {
                    msr_fails = 0;
                } else {
                    msr_fails = msr_fails.saturating_add(1);
                    if msr_fails >= 5 {
                        msr = None;
                        msr_fails = 0;
                    }
                }
            }
        } else {
            msr = None;
            msr_tried = false;
            msr_fails = 0;
        }
        let need_clock_fallback = need_clock && s.cpu_clock.is_none();
        cpu.poll(&mut s, need_load, need_clock_fallback, need_ram);

        if need & NEED_GPU != 0 {
            if gpu.is_none() && gpu_retry.is_none_or(|t| t.elapsed() >= Duration::from_secs(30)) {
                gpu_retry = Some(Instant::now());
                gpu = Gpu::detect(&mut Vec::new());
                gpu_fails = 0;
            }
            if let Some(g) = gpu.as_mut() {
                let ok = g.poll(&mut s, need);
                if ok {
                    gpu_fails = 0;
                } else {
                    gpu_fails = gpu_fails.saturating_add(1);
                    if gpu_fails >= 5 && gpu_retry.is_none_or(|t| t.elapsed() >= Duration::from_secs(30)) {
                        gpu = None;
                        gpu_fails = 0;
                    }
                }
            }
            if need & NEED_VRAM == 0 || s.vram_used.is_some() {
                vram = None;
            } else {
                let vslot = vram.get_or_insert_with(vram::Vram::new);
                if let Some(v) = vslot.as_mut() {
                    v.used_gb(&mut s);
                }
            }
        } else {
            gpu = None;
            gpu_fails = 0;
            vram = None;
        }
        if need & NEED_MOUSE_BATTERY != 0 {
            let m = mouse.get_or_insert_with(mouse::MouseBattery::new);
            if shared.mouse_recheck.swap(false, Ordering::Relaxed) {
                m.invalidate_on_device_change();
            }
            m.poll(&mut s);
        } else {
            shared.mouse_recheck.store(false, Ordering::Relaxed);
            mouse = None;
        }
        if need & NEED_FPS != 0 && game {
            if let Some(f) = frames {
                s.fps = Some(f.fps);
                s.frametime = Some(f.frametime);
                s.low1 = f.low1;
                s.frames = f.history;
            }
        }
        if debug {
            write_debug(&fg, game, &s);
        }

        if let Ok(mut g) = shared.snapshot.lock() {
            g.copy_from(&s);
        }
        if !hwnd.is_invalid() {
            unsafe {
                let _ = PostMessageW(Some(hwnd), msg, WPARAM(0), LPARAM(0));
            }
        }
        let spent = started.elapsed();
        let wait = Duration::from_millis(interval).saturating_sub(spent).as_millis().max(50) as u32;
        let mouse_ev = mouse.as_ref().and_then(|m| m.wait_handle());
        sleep_or_wake(wake, mouse_ev, wait);
    }
    fps::set_capture(false, u32::MAX);
}
