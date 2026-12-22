use std::ffi::c_void;
use std::path::PathBuf;
use windows::core::{s, w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
};

use super::{
    Snapshot, NEED_GPU_CLOCK, NEED_GPU_LOAD, NEED_GPU_POWER, NEED_GPU_TEMP, NEED_VRAM, NEED_VRAM_CLOCK,
};

type InitFn = unsafe extern "C" fn() -> i32;
type CountFn = unsafe extern "C" fn(*mut u32) -> i32;
type HandleFn = unsafe extern "C" fn(u32, *mut *mut c_void) -> i32;
type U32Fn = unsafe extern "C" fn(*mut c_void, u32, *mut u32) -> i32;
type U32OutFn = unsafe extern "C" fn(*mut c_void, *mut u32) -> i32;
type UtilFn = unsafe extern "C" fn(*mut c_void, *mut [u32; 2]) -> i32;
type MemFn = unsafe extern "C" fn(*mut c_void, *mut [u64; 3]) -> i32;

pub struct Nvml {
    lib: HMODULE,
    shutdown: Option<InitFn>,
    dev: *mut c_void,
    temp: U32Fn,
    clock: U32Fn,
    util: UtilFn,
    power: Option<U32OutFn>,
    mem: Option<MemFn>,
}

unsafe impl Send for Nvml {}

impl Drop for Nvml {
    fn drop(&mut self) {
        unsafe {
            if let Some(sd) = self.shutdown {
                let _ = sd();
            }
            if !self.lib.is_invalid() {
                let _ = FreeLibrary(self.lib);
            }
        }
    }
}

unsafe fn sym<T>(lib: HMODULE, name: windows::core::PCSTR) -> Option<T> {
    let f = GetProcAddress(lib, name)?;
    Some(std::mem::transmute_copy(&f))
}

impl Nvml {
    pub fn new() -> Option<Nvml> {
        unsafe {
            let lib = LoadLibraryExW(w!("nvml.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)
                .or_else(|_| {
                    let pf = std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".into());
                    let p = PathBuf::from(pf).join(r"NVIDIA Corporation\NVSMI\nvml.dll");
                    let ws = HSTRING::from(p.as_os_str());
                    LoadLibraryExW(
                        PCWSTR(ws.as_ptr()),
                        None,
                        LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
                    )
                })
                .ok()?;
            let shutdown = sym::<InitFn>(lib, s!("nvmlShutdown"));
            let Some(init) = sym::<InitFn>(lib, s!("nvmlInit_v2")) else {
                let _ = FreeLibrary(lib);
                return None;
            };
            let Some(handle) = sym::<HandleFn>(lib, s!("nvmlDeviceGetHandleByIndex_v2")) else {
                let _ = FreeLibrary(lib);
                return None;
            };
            if init() != 0 {
                let _ = FreeLibrary(lib);
                return None;
            }
            let cleanup = || {
                if let Some(sd) = shutdown {
                    let _ = sd();
                }
                let _ = FreeLibrary(lib);
            };

            let mem = sym::<MemFn>(lib, s!("nvmlDeviceGetMemoryInfo"));
            let mut dev: *mut c_void = std::ptr::null_mut();
            let mut count = 1u32;
            if let Some(get_count) = sym::<CountFn>(lib, s!("nvmlDeviceGetCount_v2")) {
                let mut c = 0u32;
                if get_count(&mut c) == 0 && c > 0 {
                    count = c;
                }
            }
            let mut best_vram = 0u64;
            for idx in 0..count {
                let mut d = std::ptr::null_mut();
                if handle(idx, &mut d) != 0 || d.is_null() {
                    continue;
                }
                if dev.is_null() {
                    dev = d;
                }
                if let Some(m) = mem {
                    let mut info = [0u64; 3];
                    if m(d, &mut info) == 0 && info[0] > best_vram {
                        best_vram = info[0];
                        dev = d;
                    }
                }
            }
            if dev.is_null() {
                cleanup();
                return None;
            }
            let (Some(temp), Some(clock), Some(util)) = (
                sym::<U32Fn>(lib, s!("nvmlDeviceGetTemperature")),
                sym::<U32Fn>(lib, s!("nvmlDeviceGetClockInfo")),
                sym::<UtilFn>(lib, s!("nvmlDeviceGetUtilizationRates")),
            ) else {
                cleanup();
                return None;
            };
            Some(Nvml {
                lib,
                shutdown,
                dev,
                temp,
                clock,
                util,
                power: sym(lib, s!("nvmlDeviceGetPowerUsage")),
                mem,
            })
        }
    }

    pub fn poll(&mut self, out: &mut Snapshot, need: u32) -> bool {
        const NVML_ERROR_NOT_SUPPORTED: i32 = 3;
        let requested = need & (NEED_GPU_TEMP | NEED_GPU_CLOCK | NEED_VRAM_CLOCK | NEED_GPU_LOAD | NEED_VRAM | NEED_GPU_POWER);
        if requested == 0 {
            return true;
        }
        let mut any = false;
        let mut supported_calls = 0u32;
        unsafe {
            let mut v = 0u32;
            if need & NEED_GPU_TEMP != 0 {
                let r = (self.temp)(self.dev, 0, &mut v);
                if r == 0 {
                    out.gpu_temp = Some(v as f32);
                    any = true;
                }
                if r != NVML_ERROR_NOT_SUPPORTED {
                    supported_calls += 1;
                }
            }
            if need & NEED_GPU_CLOCK != 0 {
                let r = (self.clock)(self.dev, 0, &mut v);
                if r == 0 {
                    out.gpu_clock = Some(v as f32);
                    any = true;
                }
                if r != NVML_ERROR_NOT_SUPPORTED {
                    supported_calls += 1;
                }
            }
            if need & NEED_VRAM_CLOCK != 0 {
                let r = (self.clock)(self.dev, 2, &mut v);
                if r == 0 {
                    out.vram_clock = Some(v as f32);
                    any = true;
                }
                if r != NVML_ERROR_NOT_SUPPORTED {
                    supported_calls += 1;
                }
            }
            if need & NEED_GPU_LOAD != 0 {
                let mut u = [0u32; 2];
                let r = (self.util)(self.dev, &mut u);
                if r == 0 {
                    out.gpu_load = Some(u[0] as f32);
                    any = true;
                }
                if r != NVML_ERROR_NOT_SUPPORTED {
                    supported_calls += 1;
                }
            }
            if need & NEED_VRAM != 0 {
                if let Some(m) = self.mem {
                    let mut info = [0u64; 3];
                    let r = m(self.dev, &mut info);
                    if r == 0 && info[0] > 0 {
                        out.vram_total = Some((info[0] as f64 / 1073741824.0) as f32);
                        out.vram_used = Some((info[2] as f64 / 1073741824.0) as f32);
                        any = true;
                    } else if r == NVML_ERROR_NOT_SUPPORTED {
                        self.mem = None;
                    }
                    if r != NVML_ERROR_NOT_SUPPORTED {
                        supported_calls += 1;
                    }
                }
            }
            if need & NEED_GPU_POWER != 0 {
                if let Some(p) = self.power {
                    let r = p(self.dev, &mut v);
                    if r == 0 {
                        out.gpu_power = Some(v as f32 / 1000.0);
                        any = true;
                    } else if r == NVML_ERROR_NOT_SUPPORTED {
                        self.power = None;
                    }
                    if r != NVML_ERROR_NOT_SUPPORTED {
                        supported_calls += 1;
                    }
                }
            }
        }
        any || supported_calls == 0
    }
}
