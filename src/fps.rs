use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use std::sync::Mutex;
use windows::core::{GUID, PCWSTR, PWSTR};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Diagnostics::Etw::*;
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

use crate::util::wide;

const SESSION: &str = "GlassHUD-FPS";
const KEEP_SECONDS: i64 = 15;
const KEEP_SECONDS_SHORT: i64 = 2;
const MAX_STAMPS: usize = 6000;
const MAX_STAMPS_SHORT: usize = 1500;
const PAUSE_MS: f32 = 1000.0;

const DXGI: GUID = GUID::from_u128(0xCA11C036_0102_4A2D_A6AD_F03CFED5D3C9);
const D3D9: GUID = GUID::from_u128(0x783ACA0A_790E_4D7F_8451_AA850511C6B9);
const DXGKRNL: GUID = GUID::from_u128(0x802EC45A_1E99_4B83_9920_87C98277BA9D);

const SOURCES: usize = 5;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    Starting = 0,
    Running = 1,
    NeedAdmin = 2,
    Failed = 3,
}

static STATUS: AtomicU8 = AtomicU8::new(Status::Starting as u8);
static STATE: Mutex<Option<State>> = Mutex::new(None);
static TRACE_HANDLE: Mutex<Option<CONTROLTRACE_HANDLE>> = Mutex::new(None);
static PROVIDERS_ON: AtomicBool = AtomicBool::new(false);
static STOPPING: AtomicBool = AtomicBool::new(false);
static CAPTURE_ON: AtomicBool = AtomicBool::new(false);
static TARGET_PID: AtomicU32 = AtomicU32::new(u32::MAX);
static NEED_HISTORY: AtomicBool = AtomicBool::new(false);
static DEBUG_ON: AtomicBool = AtomicBool::new(false);

#[derive(Default)]
struct Scratch {
    stamps: Vec<i64>,
    deltas: Vec<f32>,
    played: Vec<f32>,
}

thread_local! {
    static SCRATCH: RefCell<Scratch> = RefCell::new(Scratch::default());
}

struct Proc {
    stamps: [VecDeque<i64>; SOURCES],
    last: i64,
    last_direct: i64,
}

struct State {
    freq: i64,
    procs: HashMap<u32, Proc>,
    last_prune: i64,
}

pub struct Frames {
    pub fps: f32,
    pub frametime: f32,
    pub low1: Option<f32>,
    pub history: Vec<f32>,
}

fn set_providers(handle: CONTROLTRACE_HANDLE, on: bool) -> bool {
    if on {
        let a = enable(handle, &DXGI, &[42, 55], u64::MAX);
        let b = enable(handle, &D3D9, &[1], u64::MAX);
        let c = enable(handle, &DXGKRNL, &[168, 184, 215], 0x8000_0000_0000_0001);
        PROVIDERS_ON.store(a || b || c, Ordering::Release);
        a || b || c
    } else {
        unsafe {
            for guid in [&DXGI, &D3D9, &DXGKRNL] {
                let _ = EnableTraceEx2(
                    handle,
                    guid,
                    EVENT_CONTROL_CODE_DISABLE_PROVIDER.0,
                    0,
                    0,
                    0,
                    0,
                    None,
                );
            }
        }
        PROVIDERS_ON.store(false, Ordering::Release);
        true
    }
}

/// Управляет длиной буфера ETW-меток (15с при графике/1% low, иначе 2с) и режимом отладки.
pub fn set_options(need_history: bool, debug: bool) {
    NEED_HISTORY.store(need_history, Ordering::Relaxed);
    DEBUG_ON.store(debug, Ordering::Relaxed);
}

/// Управляет фильтрацией ETW-событий и подпиской провайдеров в реальном времени без перезапуска сессии.
pub fn set_capture(enabled: bool, target_pid: u32) {
    let effective_target = if target_pid == 0 { u32::MAX } else { target_pid };
    let effective_enabled = enabled && target_pid != 0;
    let prev_target = TARGET_PID.swap(effective_target, Ordering::AcqRel);
    if let Ok(g) = TRACE_HANDLE.lock() {
        CAPTURE_ON.store(effective_enabled, Ordering::Release);
        if let Some(h) = *g {
            if PROVIDERS_ON.load(Ordering::Acquire) != effective_enabled {
                let _ = set_providers(h, effective_enabled);
            }
        }
    } else {
        CAPTURE_ON.store(effective_enabled, Ordering::Release);
    }
    if !effective_enabled {
        if let Ok(mut g) = STATE.lock() {
            if let Some(st) = g.as_mut() {
                if !st.procs.is_empty() {
                    st.procs.clear();
                    st.procs.shrink_to_fit();
                }
            }
        }
    } else if prev_target != effective_target {
        if let Ok(mut g) = STATE.lock() {
            if let Some(st) = g.as_mut() {
                st.procs.retain(|&id, _| id == effective_target);
            }
        }
    }
}

pub fn status() -> Status {
    match STATUS.load(Ordering::Relaxed) {
        1 => Status::Running,
        2 => Status::NeedAdmin,
        3 => Status::Failed,
        _ => Status::Starting,
    }
}

fn source_index(provider: &GUID, id: u16) -> Option<usize> {
    if *provider == DXGI && (id == 42 || id == 55) {
        Some(0)
    } else if *provider == D3D9 && id == 1 {
        Some(1)
    } else if *provider == DXGKRNL {
        match id {
            184 => Some(2),
            168 => Some(3),
            215 => Some(4),
            _ => None,
        }
    } else {
        None
    }
}

unsafe extern "system" fn on_event(rec: *mut EVENT_RECORD) {
    if rec.is_null() || !CAPTURE_ON.load(Ordering::Acquire) {
        return;
    }
    let rec = &*rec;
    let h = &rec.EventHeader;
    let pid = h.ProcessId;
    let target = TARGET_PID.load(Ordering::Acquire);
    if target == u32::MAX || pid != target {
        return;
    }
    let Some(src) = source_index(&h.ProviderId, h.EventDescriptor.Id) else { return };
    let ts = h.TimeStamp;
    let need_history = NEED_HISTORY.load(Ordering::Relaxed);
    let debug_on = DEBUG_ON.load(Ordering::Relaxed);
    let Ok(mut guard) = STATE.lock() else { return };
    let Some(st) = guard.as_mut() else { return };
    let (keep_secs, max_stamps) = if need_history {
        (KEEP_SECONDS, MAX_STAMPS)
    } else {
        (KEEP_SECONDS_SHORT, MAX_STAMPS_SHORT)
    };
    let keep = st.freq.saturating_mul(keep_secs);
    let p = st
        .procs
        .entry(pid)
        .or_insert_with(|| Proc { stamps: Default::default(), last: ts, last_direct: 0 });
    if ts > p.last {
        p.last = ts;
    }
    if src < 2 {
        if ts > p.last_direct {
            p.last_direct = ts;
        }
    } else if !debug_on && p.last_direct != 0 && ts.saturating_sub(p.last_direct) < st.freq {
        for dq in &mut p.stamps[2..] {
            if !dq.is_empty() {
                dq.clear();
            }
        }
        return;
    }
    let q = &mut p.stamps[src];
    q.push_back(ts);
    // Локальная коррекция out-of-order меток с разных ядер (в пределах последних 4 элементов).
    let mut idx = q.len().saturating_sub(1);
    let min_idx = idx.saturating_sub(4);
    while idx > min_idx && q[idx - 1] > q[idx] {
        q.swap(idx - 1, idx);
        idx -= 1;
    }
    while q.len() > max_stamps || q.front().is_some_and(|&f| ts.saturating_sub(f) > keep) {
        q.pop_front();
    }
    if !need_history && q.capacity() > MAX_STAMPS_SHORT * 2 {
        q.shrink_to(MAX_STAMPS_SHORT);
    }
    if ts < st.last_prune {
        st.last_prune = ts;
    } else if ts.saturating_sub(st.last_prune) > st.freq.saturating_mul(5) {
        st.last_prune = ts;
        let limit = st.freq.saturating_mul(5);
        st.procs.retain(|&id, p| id == target && ts.saturating_sub(p.last) < limit);
        if st.procs.capacity() > 32 && st.procs.len() * 4 < st.procs.capacity() {
            st.procs.shrink_to_fit();
        }
    }
}

/// Возвращает 8-байтно выровненный буфер для EVENT_TRACE_PROPERTIES (устраняет UB с выравниванием).
fn props_buffer() -> Vec<u64> {
    let name = wide(SESSION);
    let base = std::mem::size_of::<EVENT_TRACE_PROPERTIES>();
    let bytes = base + name.len() * 2 + 2048;
    let words = bytes.div_ceil(std::mem::size_of::<u64>());
    let mut buf = vec![0u64; words];
    let props = buf.as_mut_ptr() as *mut EVENT_TRACE_PROPERTIES;
    unsafe {
        (*props).Wnode.BufferSize = (words * std::mem::size_of::<u64>()) as u32;
        (*props).Wnode.Flags = WNODE_FLAG_TRACED_GUID;
        (*props).Wnode.ClientContext = 1;
        (*props).LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
        (*props).BufferSize = 32;
        (*props).MinimumBuffers = 4;
        (*props).MaximumBuffers = 16;
        (*props).FlushTimer = 1;
        (*props).LogFileMode |= EVENT_TRACE_NO_PER_PROCESSOR_BUFFERING;
        (*props).LoggerNameOffset = base as u32;
    }
    buf
}

/// Lock-free остановка ETW-сессии (безопасно вызывать из panic hook).
pub fn emergency_stop() {
    CAPTURE_ON.store(false, Ordering::Release);
    STOPPING.store(true, Ordering::Release);
    if status() != Status::NeedAdmin {
        stop_session();
    }
}

fn stop_session() {
    let name = wide(SESSION);
    let mut buf = props_buffer();
    unsafe {
        let _ = ControlTraceW(
            CONTROLTRACE_HANDLE::default(),
            PCWSTR(name.as_ptr()),
            buf.as_mut_ptr() as *mut EVENT_TRACE_PROPERTIES,
            EVENT_TRACE_CONTROL_STOP,
        );
    }
}

fn enable(handle: CONTROLTRACE_HANDLE, guid: &GUID, ids: &[u16], keywords: u64) -> bool {
    let mut filter = vec![0u8; 4 + ids.len() * 2];
    filter[0] = 1;
    filter[2..4].copy_from_slice(&(ids.len() as u16).to_le_bytes());
    for (i, id) in ids.iter().enumerate() {
        filter[4 + i * 2..6 + i * 2].copy_from_slice(&id.to_le_bytes());
    }
    let mut desc = EVENT_FILTER_DESCRIPTOR {
        Ptr: filter.as_ptr() as u64,
        Size: filter.len() as u32,
        Type: EVENT_FILTER_TYPE_EVENT_ID,
    };
    let params = ENABLE_TRACE_PARAMETERS {
        Version: ENABLE_TRACE_PARAMETERS_VERSION_2,
        EnableFilterDesc: &mut desc,
        FilterDescCount: 1,
        ..Default::default()
    };
    unsafe {
        EnableTraceEx2(
            handle,
            guid,
            EVENT_CONTROL_CODE_ENABLE_PROVIDER.0,
            TRACE_LEVEL_VERBOSE as u8,
            keywords,
            0,
            0,
            Some(&params),
        ) == ERROR_SUCCESS
    }
}

pub fn start() {
    std::thread::Builder::new().name("etw".into()).spawn(run).ok();
}

fn run() {
    let mut freq = 0i64;
    unsafe {
        let _ = QueryPerformanceFrequency(&mut freq);
    }
    if let Ok(mut g) = STATE.lock() {
        *g = Some(State { freq: freq.max(1), procs: HashMap::new(), last_prune: 0 });
    }
    let mut delay = 2u64;
    loop {
        session();
        if STOPPING.load(Ordering::Relaxed) || status() == Status::NeedAdmin {
            return;
        }
        std::thread::sleep(std::time::Duration::from_secs(delay));
        delay = (delay * 2).min(60);
        if STOPPING.load(Ordering::Relaxed) {
            return;
        }
    }
}

fn session() {
    stop_session();
    let name = wide(SESSION);
    let mut buf = props_buffer();
    let mut handle = CONTROLTRACE_HANDLE::default();
    let err = unsafe { StartTraceW(&mut handle, PCWSTR(name.as_ptr()), buf.as_mut_ptr() as *mut EVENT_TRACE_PROPERTIES) };
    if err != ERROR_SUCCESS {
        let st = if err.0 == 5 { Status::NeedAdmin } else { Status::Failed };
        STATUS.store(st as u8, Ordering::Relaxed);
        return;
    }

    let ok = {
        let Ok(mut g) = TRACE_HANDLE.lock() else {
            stop_session();
            STATUS.store(Status::Failed as u8, Ordering::Relaxed);
            return;
        };
        if STOPPING.load(Ordering::Relaxed) {
            stop_session();
            return;
        }
        let on = CAPTURE_ON.load(Ordering::Relaxed);
        let ok = set_providers(handle, on);
        if on && !ok {
            false
        } else {
            *g = Some(handle);
            true
        }
    };
    if !ok {
        stop_session();
        STATUS.store(Status::Failed as u8, Ordering::Relaxed);
        return;
    }

    let mut logname = wide(SESSION);
    let mut logfile = EVENT_TRACE_LOGFILEW {
        LoggerName: PWSTR(logname.as_mut_ptr()),
        Anonymous1: EVENT_TRACE_LOGFILEW_0 {
            ProcessTraceMode: PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD,
        },
        Anonymous2: EVENT_TRACE_LOGFILEW_1 { EventRecordCallback: Some(on_event) },
        ..Default::default()
    };
    let trace = unsafe { OpenTraceW(&mut logfile) };
    if trace.Value == u64::MAX {
        if let Ok(mut g) = TRACE_HANDLE.lock() {
            *g = None;
        }
        stop_session();
        STATUS.store(Status::Failed as u8, Ordering::Relaxed);
        return;
    }
    STATUS.store(Status::Running as u8, Ordering::Relaxed);
    unsafe {
        let _ = ProcessTrace(&[trace], None, None);
        let _ = CloseTrace(trace);
    }
    if let Ok(mut g) = TRACE_HANDLE.lock() {
        *g = None;
    }
    stop_session();
    if !STOPPING.load(Ordering::Acquire) {
        STATUS.store(Status::Failed as u8, Ordering::Relaxed);
    }
}

pub fn shutdown() {
    if STOPPING.swap(true, Ordering::Relaxed) {
        return;
    }
    CAPTURE_ON.store(false, Ordering::Relaxed);
    if let Ok(mut g) = TRACE_HANDLE.lock() {
        *g = None;
    }
    if status() != Status::NeedAdmin {
        stop_session();
    }
    if let Ok(mut g) = STATE.lock() {
        *g = None;
    }
}

pub fn source_counts(pid: u32) -> [usize; SOURCES] {
    let mut out = [0usize; SOURCES];
    let Ok(guard) = STATE.lock() else { return out };
    let Some(st) = guard.as_ref() else { return out };
    let Some(p) = st.procs.get(&pid) else { return out };
    for (i, q) in p.stamps.iter().enumerate() {
        if let Some(&last) = q.back() {
            out[i] = q.iter().rev().take_while(|&&t| last.saturating_sub(t) <= st.freq).count();
        }
    }
    out
}

fn best_queue(st: &State, pid: u32, now: i64) -> Option<(&VecDeque<i64>, i64)> {
    let p = st.procs.get(&pid)?;
    let window = st.freq;
    let stale_limit = st.freq.saturating_mul(5) / 2;
    let count = |q: &VecDeque<i64>| match q.back() {
        Some(&last) if now.saturating_sub(last) < stale_limit => {
            q.iter().rev().take_while(|&&t| last.saturating_sub(t) <= window).count()
        }
        _ => 0,
    };
    // Приоритет 1: прямые Present-события DXGI (0) и D3D9 (1) — исключает удвоение FPS от DxgKrnl.
    let (c0, c1) = (count(&p.stamps[0]), count(&p.stamps[1]));
    if c0 >= 2 || c1 >= 2 {
        let best = if c0 >= c1 { &p.stamps[0] } else { &p.stamps[1] };
        return Some((best, st.freq));
    }
    // Приоритет 2 (Vulkan / OpenGL / UWP): DxgKrnl Present (2) → Flip (3) → PresentHistory (4).
    for idx in [2, 3, 4] {
        if count(&p.stamps[idx]) >= 2 {
            return Some((&p.stamps[idx], st.freq));
        }
    }
    None
}

/// Быстрый расчёт FPS без аллокаций и копирований, если не нужны 1% low и график.
fn fast_fps(q: &VecDeque<i64>, freq: i64, now: i64) -> Option<f32> {
    let &last = q.back()?;
    let mut prev = last;
    let mut monotonic = true;
    let mut first = last;
    let mut n = 0usize;
    for &t in q.iter().rev() {
        if t > prev {
            monotonic = false;
            break;
        }
        prev = t;
        if last.saturating_sub(t) <= freq {
            first = t;
            n += 1;
        } else {
            break;
        }
    }
    if !monotonic || n < 2 {
        return None;
    }
    let raw_span = last.saturating_sub(first);
    let age = now.saturating_sub(last);
    let avg_dt = raw_span / (n as i64 - 1).max(1);
    let eff_span = if now > last && age > avg_dt.saturating_mul(2).max(freq / 4) {
        now.saturating_sub(first)
    } else {
        raw_span
    };
    let span = eff_span as f64 / freq as f64;
    if span < 0.0005 {
        return None;
    }
    let fps = ((n - 1) as f64 / span) as f32;
    fps.is_finite().then_some(fps)
}

pub fn frames(pid: u32, history_len: usize, want_low1: bool) -> Option<Frames> {
    let mut now = 0i64;
    unsafe {
        let _ = QueryPerformanceCounter(&mut now);
    }
    if history_len == 0 && !want_low1 {
        let guard = STATE.lock().ok()?;
        let st = guard.as_ref()?;
        let (best, freq) = best_queue(st, pid, now)?;
        if let Some(fps) = fast_fps(best, freq, now) {
            return Some(Frames { fps, frametime: 1000.0 / fps, low1: None, history: Vec::new() });
        }
    }

    SCRATCH.with(|cell| {
        let mut sc = cell.borrow_mut();
        sc.stamps.clear();
        let freq = {
            let guard = STATE.lock().ok()?;
            let st = guard.as_ref()?;
            let (best, freq) = best_queue(st, pid, now)?;
            sc.stamps.extend(best.iter().copied());
            freq
        };
        if !sc.stamps.windows(2).all(|w| w[0] <= w[1]) {
            sc.stamps.sort_unstable();
        }
        let last = *sc.stamps.last()?;
        let first_recent = sc.stamps.partition_point(|&t| last.saturating_sub(t) > freq);
        let recent = &sc.stamps[first_recent..];
        if recent.len() < 2 {
            return None;
        }
        let raw_span = last.saturating_sub(recent[0]);
        let age = now.saturating_sub(last);
        let avg_dt = raw_span / (recent.len() as i64 - 1).max(1);
        let eff_span = if now > last && age > avg_dt.saturating_mul(2).max(freq / 4) {
            now.saturating_sub(recent[0])
        } else {
            raw_span
        };
        let span = eff_span as f64 / freq as f64;
        if span < 0.0005 {
            return None;
        }
        let fps = ((recent.len() - 1) as f64 / span) as f32;
        if !fps.is_finite() || fps <= 0.0 {
            return None;
        }
        if history_len == 0 && !want_low1 {
            return Some(Frames { fps, frametime: 1000.0 / fps, low1: None, history: Vec::new() });
        }

        let to_ms = 1000.0 / freq as f64;
        let Scratch { stamps, deltas, played } = &mut *sc;
        deltas.clear();
        played.clear();
        let slice = if !want_low1 && history_len > 0 {
            let from = stamps.len().saturating_sub(history_len + 1);
            &stamps[from..]
        } else {
            &stamps[..]
        };
        for w in slice.windows(2) {
            let dt = w[1].saturating_sub(w[0]) as f64 * to_ms;
            if dt > 0.0 {
                let d = dt as f32;
                if d < PAUSE_MS {
                    if history_len > 0 {
                        deltas.push(d);
                    }
                    if want_low1 {
                        played.push(d);
                    }
                }
            }
        }
        let low1 = if want_low1 && played.len() >= 30 {
            let n = (played.len() / 100).max(1);
            played.select_nth_unstable_by(n - 1, |a, b| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));
            let avg = played[..n].iter().sum::<f32>() / n as f32;
            (avg > 0.0).then(|| 1000.0 / avg)
        } else {
            None
        };
        let history = if history_len > 0 {
            let start = deltas.len().saturating_sub(history_len);
            deltas[start..].to_vec()
        } else {
            Vec::new()
        };
        Some(Frames { fps, frametime: 1000.0 / fps, low1, history })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fast_fps_monotonic_and_edges() {
        let mut q = VecDeque::new();
        assert!(fast_fps(&q, 1000, 1000).is_none());
        q.push_back(100);
        assert!(fast_fps(&q, 1000, 1000).is_none());

        q.clear();
        for i in 0..=60 {
            q.push_back(i * 10);
        }
        let fps = fast_fps(&q, 1000, 600).expect("expected valid fps");
        assert!((fps - 100.0).abs() < 0.01);

        // Non-monotonic timestamps should fall back (return None)
        q.push_back(590);
        assert!(fast_fps(&q, 1000, 600).is_none());

        // Zero span should return None
        q.clear();
        q.push_back(500);
        q.push_back(500);
        assert!(fast_fps(&q, 1000, 500).is_none());
    }
}
