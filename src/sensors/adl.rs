use std::ffi::c_void;
use std::sync::Mutex;
use windows::core::{s, w};
use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};

use super::Snapshot;

const MAX_SENSORS: usize = 256;
const ADAPTER_INFO_SIZE: usize = 1572;

const CLK_GFX: usize = 1;
const CLK_MEM: usize = 2;
const TEMP_EDGE: usize = 8;
const TEMP_MEM: usize = 9;
const FAN_RPM: usize = 14;
const ACTIVITY_GFX: usize = 19;
const ASIC_POWER: usize = 23;
const TEMP_HOTSPOT: usize = 27;
const TEMP_GFX: usize = 28;
const GFX_POWER: usize = 30;
const BOARD_POWER: usize = 52;
const BOARD_POWER_ALT: usize = 73;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Sensor {
    supported: i32,
    value: i32,
}

#[repr(C)]
struct PmLog {
    size: i32,
    sensors: [Sensor; MAX_SENSORS],
}

type MallocCb = unsafe extern "system" fn(i32) -> *mut c_void;
type CreateFn = unsafe extern "C" fn(MallocCb, i32, *mut *mut c_void) -> i32;
type DestroyFn = unsafe extern "C" fn(*mut c_void) -> i32;
type CountFn = unsafe extern "C" fn(*mut c_void, *mut i32) -> i32;
type InfoFn = unsafe extern "C" fn(*mut c_void, *mut u8, i32) -> i32;
type QueryFn = unsafe extern "C" fn(*mut c_void, i32, *mut PmLog) -> i32;
type MemInfoFn = unsafe extern "C" fn(*mut c_void, i32, *mut MemInfo) -> i32;
type VramUsageFn = unsafe extern "C" fn(*mut c_void, i32, *mut i32) -> i32;

#[repr(C)]
struct MemInfo {
    size: i64,
    kind: [u8; 256],
    bandwidth: i64,
}

static ADL_ALLOCS: Mutex<Vec<(usize, std::alloc::Layout)>> = Mutex::new(Vec::new());
static ADL_INSTANCES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

unsafe extern "system" fn adl_malloc(size: i32) -> *mut c_void {
    if size <= 0 {
        return std::ptr::null_mut();
    }
    let Ok(layout) = std::alloc::Layout::from_size_align(size as usize, 16) else {
        return std::ptr::null_mut();
    };
    let p = std::alloc::alloc_zeroed(layout);
    if p.is_null() {
        return std::ptr::null_mut();
    }
    let mut list = ADL_ALLOCS.lock().unwrap_or_else(|e| e.into_inner());
    list.push((p as usize, layout));
    p as *mut c_void
}

fn free_adl_allocs_if_idle() {
    if ADL_INSTANCES.load(std::sync::atomic::Ordering::Acquire) != 0 {
        return;
    }
    let mut list = ADL_ALLOCS.lock().unwrap_or_else(|e| e.into_inner());
    if ADL_INSTANCES.load(std::sync::atomic::Ordering::Acquire) != 0 {
        return;
    }
    for (addr, layout) in list.drain(..) {
        unsafe {
            std::alloc::dealloc(addr as *mut u8, layout);
        }
    }
}

pub struct Adl {
    lib: HMODULE,
    ctx: *mut c_void,
    destroy: Option<DestroyFn>,
    adapter: i32,
    query: QueryFn,
    vram_usage: Option<VramUsageFn>,
    vram_total: Option<f32>,
    log: Box<PmLog>,
}

unsafe impl Send for Adl {}

impl Drop for Adl {
    fn drop(&mut self) {
        unsafe {
            if let Some(d) = self.destroy {
                if !self.ctx.is_null() {
                    let _ = d(self.ctx);
                }
            }
            if !self.lib.is_invalid() {
                let _ = FreeLibrary(self.lib);
            }
        }
        ADL_INSTANCES.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
        free_adl_allocs_if_idle();
    }
}

unsafe fn sym<T>(lib: HMODULE, name: windows::core::PCSTR) -> Option<T> {
    let f = GetProcAddress(lib, name)?;
    Some(std::mem::transmute_copy(&f))
}

impl Adl {
    pub fn probe(log_out: &mut Vec<String>) -> Option<Adl> {
        unsafe {
            let Ok(lib) = LoadLibraryExW(w!("atiadlxx.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)
                .or_else(|_| LoadLibraryExW(w!("atiadlxy.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32))
            else {
                log_out.push("ADL: atiadlxx.dll не найден".into());
                return None;
            };
            let (Some(create), Some(destroy_fn), Some(count), Some(info), Some(query)) = (
                sym::<CreateFn>(lib, s!("ADL2_Main_Control_Create")),
                sym::<DestroyFn>(lib, s!("ADL2_Main_Control_Destroy")),
                sym::<CountFn>(lib, s!("ADL2_Adapter_NumberOfAdapters_Get")),
                sym::<InfoFn>(lib, s!("ADL2_Adapter_AdapterInfo_Get")),
                sym::<QueryFn>(lib, s!("ADL2_New_QueryPMLogData_Get")),
            ) else {
                let _ = FreeLibrary(lib);
                log_out.push("ADL: нет нужных функций в dll".into());
                return None;
            };
            let destroy = Some(destroy_fn);

            ADL_INSTANCES.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            let mut ctx: *mut c_void = std::ptr::null_mut();
            let r = create(adl_malloc, 1, &mut ctx);
            if r != 0 || ctx.is_null() {
                let _ = FreeLibrary(lib);
                ADL_INSTANCES.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
                free_adl_allocs_if_idle();
                log_out.push(format!("ADL: Main_Control_Create = {r}"));
                return None;
            }
            let cleanup = |ctx: *mut c_void| {
                if let Some(d) = destroy {
                    let _ = d(ctx);
                }
                let _ = FreeLibrary(lib);
                ADL_INSTANCES.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
                free_adl_allocs_if_idle();
            };
            let mut n = 0i32;
            let r = count(ctx, &mut n);
            if r != 0 || n <= 0 || n > 128 {
                cleanup(ctx);
                log_out.push(format!("ADL: NumberOfAdapters = {r}, n = {n}"));
                return None;
            }
            log_out.push(format!("ADL: адаптеров {n}"));
            let Some(buf_len) = ADAPTER_INFO_SIZE.checked_mul(n as usize) else {
                cleanup(ctx);
                return None;
            };
            let mut buf = vec![0u8; buf_len];
            for i in 0..n as usize {
                buf[i * ADAPTER_INFO_SIZE..i * ADAPTER_INFO_SIZE + 4].copy_from_slice(&(ADAPTER_INFO_SIZE as i32).to_le_bytes());
            }
            let r = info(ctx, buf.as_mut_ptr(), buf.len() as i32);
            if r != 0 {
                cleanup(ctx);
                log_out.push(format!("ADL: AdapterInfo_Get = {r}"));
                return None;
            }
            let rd = |off: usize| -> i32 {
                buf.get(off..off + 4)
                    .and_then(|s| s.try_into().ok())
                    .map(i32::from_le_bytes)
                    .unwrap_or(0)
            };
            let mut log: Box<PmLog> = Box::new(PmLog { size: 0, sensors: [Sensor::default(); MAX_SENSORS] });
            let mem_info = sym::<MemInfoFn>(lib, s!("ADL2_Adapter_MemoryInfo_Get"));
            let vram_usage = sym::<VramUsageFn>(lib, s!("ADL2_Adapter_DedicatedVRAMUsage_Get"));
            let mut tried = Vec::new();
            let mut best: Option<(i32, Option<f32>, f32)> = None;
            for i in 0..n as usize {
                let base = i * ADAPTER_INFO_SIZE;
                let index = rd(base + 4);
                let bus = rd(base + 4 + 4 + 256);
                let vendor = rd(base + 4 + 4 + 256 + 12);
                if (vendor != 0x1002 && vendor != 1002) || tried.contains(&bus) {
                    continue;
                }
                tried.push(bus);
                log.size = std::mem::size_of::<PmLog>() as i32;
                log.sensors.fill(Sensor::default());
                let r = query(ctx, index, &mut *log);
                let supported: Vec<(usize, i32)> =
                    (0..MAX_SENSORS).filter(|&k| log.sensors[k].supported != 0).map(|k| (k, log.sensors[k].value)).collect();
                log_out.push(format!("ADL: адаптер {index} bus {bus}: QueryPMLogData = {r}, датчики {supported:?}"));
                if r == 0 {
                    let s = &log.sensors;
                    if s[TEMP_EDGE].supported != 0 || s[TEMP_HOTSPOT].supported != 0 || s[CLK_GFX].supported != 0 {
                        let vram_total = mem_info.and_then(|f| {
                            let mut mi = MemInfo { size: 0, kind: [0; 256], bandwidth: 0 };
                            (f(ctx, index, &mut mi) == 0 && mi.size > 0).then(|| (mi.size as f64 / 1073741824.0) as f32)
                        });
                        let score = vram_total.unwrap_or(0.0);
                        if best.is_none_or(|(_, _, bs)| score > bs) {
                            best = Some((index, vram_total, score));
                        }
                    }
                }
            }
            if let Some((adapter, vram_total, _)) = best {
                log_out.push(format!("ADL: выбран адаптер {adapter}, VRAM total {:?} GB", vram_total));
                return Some(Adl { lib, ctx, destroy, adapter, query, vram_usage, vram_total, log });
            }
            cleanup(ctx);
            log_out.push("ADL: подходящий адаптер не найден".into());
            None
        }
    }

    pub fn poll(&mut self, out: &mut Snapshot, need: u32) -> bool {
        use super::{
            NEED_GPU_CLOCK, NEED_GPU_EXTRA, NEED_GPU_LOAD, NEED_GPU_POWER, NEED_GPU_TEMP, NEED_VRAM, NEED_VRAM_CLOCK,
        };
        let need_vram = need & NEED_VRAM != 0;
        let need_pmlog =
            need & (NEED_GPU_CLOCK | NEED_VRAM_CLOCK | NEED_GPU_TEMP | NEED_GPU_EXTRA | NEED_GPU_LOAD | NEED_GPU_POWER) != 0;
        if need_pmlog {
            self.log.size = std::mem::size_of::<PmLog>() as i32;
            self.log.sensors.fill(Sensor::default());
            if unsafe { (self.query)(self.ctx, self.adapter, &mut *self.log) } != 0 {
                return false;
            }
            let s = &self.log.sensors;
            let get = |i: usize| (s[i].supported != 0).then(|| s[i].value as f32);
            out.gpu_clock = get(CLK_GFX);
            out.vram_clock = get(CLK_MEM);
            out.gpu_temp = get(TEMP_EDGE).or(get(TEMP_GFX));
            out.gpu_hotspot = get(TEMP_HOTSPOT);
            out.gpu_mem_temp = get(TEMP_MEM);
            out.gpu_fan = get(FAN_RPM);
            out.gpu_load = get(ACTIVITY_GFX).map(|v| v.clamp(0.0, 100.0));
            out.gpu_power = get(ASIC_POWER).or(get(BOARD_POWER)).or(get(BOARD_POWER_ALT)).or(get(GFX_POWER));
        }
        out.vram_total = self.vram_total;
        if need_vram {
            if let Some(vu) = self.vram_usage {
                let mut mb = 0i32;
                if unsafe { vu(self.ctx, self.adapter, &mut mb) } == 0 && mb >= 0 {
                    out.vram_used = Some(mb as f32 / 1024.0);
                }
            }
        }
        true
    }
}
