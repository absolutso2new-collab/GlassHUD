use std::time::Instant;
use windows::core::w;
use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Threading::{GetCurrentThread, SetThreadAffinityMask};

use super::Snapshot;
use crate::vendor::{self, Vendor};

static INTEL_MSR: &[u8] = include_bytes!("../../assets/IntelMSR.bin");
static AMD_F17: &[u8] = include_bytes!("../../assets/AMDFamily17.bin");

const DEVICE_TYPE: u32 = 41394 << 16;
const IOCTL_LOAD: u32 = DEVICE_TYPE | (0x821 << 2);
const IOCTL_EXEC: u32 = DEVICE_TYPE | (0x841 << 2);
const NAME_LEN: usize = 32;

const INTEL_MPERF: u32 = 0xE7;
const INTEL_APERF: u32 = 0xE8;
const INTEL_PERF_STATUS: u32 = 0x198;
const INTEL_TEMPERATURE_TARGET: u32 = 0x1A2;
const INTEL_PACKAGE_THERM_STATUS: u32 = 0x1B1;
const INTEL_RAPL_POWER_UNIT: u32 = 0x606;
const INTEL_PKG_ENERGY_STATUS: u32 = 0x611;

const AMD_MPERF: u32 = 0xC000_00E7;
const AMD_APERF: u32 = 0xC000_00E8;
const AMD_PWR_UNIT: u32 = 0xC001_0299;
const AMD_PKG_ENERGY_STAT: u32 = 0xC001_029B;
const AMD_SMN_THM_TCON_CUR_TMP: u32 = 0x0005_9800;

pub struct CpuSensor {
    h: HANDLE,
    amd: bool,
    tjmax: f32,
    tctl_offset: f32,
    base_mhz: f64,
    energy_unit: f64,
    energy_msr: u32,
    last: Option<(u32, Instant)>,
    last_perf: Option<(u64, u64)>,
}

unsafe impl Send for CpuSensor {}

#[cfg(target_arch = "x86_64")]
fn amd_family() -> u32 {
    let r = std::arch::x86_64::__cpuid(1);
    let base = (r.eax >> 8) & 0xF;
    let ext = (r.eax >> 20) & 0xFF;
    if base == 0xF {
        base + ext
    } else {
        base
    }
}

#[cfg(not(target_arch = "x86_64"))]
fn amd_family() -> u32 {
    0
}

#[cfg(target_arch = "x86_64")]
fn amd_tctl_offset() -> f32 {
    let max_ext = std::arch::x86_64::__cpuid(0x8000_0000).eax;
    if max_ext < 0x8000_0004 {
        return 0.0;
    }
    let mut bytes = [0u8; 48];
    for (i, leaf) in [0x8000_0002u32, 0x8000_0003, 0x8000_0004].into_iter().enumerate() {
        let r = std::arch::x86_64::__cpuid(leaf);
        let o = i * 16;
        bytes[o..o + 4].copy_from_slice(&r.eax.to_le_bytes());
        bytes[o + 4..o + 8].copy_from_slice(&r.ebx.to_le_bytes());
        bytes[o + 8..o + 12].copy_from_slice(&r.ecx.to_le_bytes());
        bytes[o + 12..o + 16].copy_from_slice(&r.edx.to_le_bytes());
    }
    let brand = String::from_utf8_lossy(&bytes).to_ascii_uppercase();
    if brand.contains("1600X") || brand.contains("1700X") || brand.contains("1800X") {
        20.0
    } else if brand.contains("2700X") {
        10.0
    } else if brand.contains("THREADRIPPER")
        && (brand.contains("1900X")
            || brand.contains("1920X")
            || brand.contains("1950X")
            || brand.contains("2920X")
            || brand.contains("2950X")
            || brand.contains("2970WX")
            || brand.contains("2990WX"))
    {
        27.0
    } else {
        0.0
    }
}

#[cfg(not(target_arch = "x86_64"))]
fn amd_tctl_offset() -> f32 {
    0.0
}

fn base_mhz() -> f64 {
    let mut mhz = 0u32;
    unsafe {
        use windows::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD};
        let mut size = 4u32;
        let _ = RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!("HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0"),
            w!("~MHz"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut mhz as *mut u32 as *mut _),
            Some(&mut size),
        );
    }
    mhz as f64
}

impl CpuSensor {
    pub fn new() -> Result<CpuSensor, String> {
        let (blob, amd) = match vendor::cpu() {
            Vendor::Intel => (INTEL_MSR, false),
            Vendor::Amd if amd_family() >= 0x17 => (AMD_F17, true),
            _ => return Err("PawnIO: процессор не поддерживается".into()),
        };
        let h = unsafe {
            CreateFileW(
                w!("\\\\?\\GLOBALROOT\\Device\\PawnIO"),
                (GENERIC_READ | GENERIC_WRITE).0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        }
        .map_err(|e| format!("PawnIO: драйвер недоступен ({})", e.message()))?;
        let mut got = 0u32;
        let loaded = unsafe {
            DeviceIoControl(
                h,
                IOCTL_LOAD,
                Some(blob.as_ptr() as *const _),
                blob.len() as u32,
                None,
                0,
                Some(&mut got),
                None,
            )
        };
        if let Err(e) = loaded {
            unsafe {
                let _ = CloseHandle(h);
            }
            return Err(format!("PawnIO: модуль не загрузился ({})", e.message()));
        }
        let mut m = CpuSensor {
            h,
            amd,
            tjmax: 100.0,
            tctl_offset: if amd { amd_tctl_offset() } else { 0.0 },
            base_mhz: base_mhz(),
            energy_unit: 0.0,
            energy_msr: if amd { AMD_PKG_ENERGY_STAT } else { INTEL_PKG_ENERGY_STATUS },
            last: None,
            last_perf: None,
        };
        if !amd {
            if let Some(v) = m.exec("ioctl_read_msr", INTEL_TEMPERATURE_TARGET) {
                let t = ((v >> 16) & 0xFF) as f32;
                if t > 0.0 {
                    m.tjmax = t;
                }
            }
        }
        if let Some(v) = m.exec("ioctl_read_msr", if amd { AMD_PWR_UNIT } else { INTEL_RAPL_POWER_UNIT }) {
            m.energy_unit = 1.0 / (1u64 << ((v >> 8) & 0x1F)) as f64;
        }
        if m.temperature().is_none() {
            return Err("PawnIO: температура не читается".into());
        }
        Ok(m)
    }

    fn exec(&self, name: &str, arg: u32) -> Option<u64> {
        let mut input = [0u8; NAME_LEN + 8];
        let n = name.as_bytes();
        input[..n.len().min(NAME_LEN - 1)].copy_from_slice(&n[..n.len().min(NAME_LEN - 1)]);
        input[NAME_LEN..].copy_from_slice(&(arg as u64).to_le_bytes());
        let mut out = [0u8; 8];
        let mut got = 0u32;
        unsafe {
            DeviceIoControl(
                self.h,
                IOCTL_EXEC,
                Some(input.as_ptr() as *const _),
                input.len() as u32,
                Some(out.as_mut_ptr() as *mut _),
                out.len() as u32,
                Some(&mut got),
                None,
            )
            .ok()?;
        }
        (got >= 8).then(|| u64::from_le_bytes(out))
    }

    fn temperature(&self) -> Option<f32> {
        if self.amd {
            let v = self.exec("ioctl_read_smn", AMD_SMN_THM_TCON_CUR_TMP)? as u32;
            let mut t = ((v >> 21) & 0x7FF) as f32 * 0.125;
            if v & 0x8_0000 != 0 {
                t -= 49.0;
            }
            t -= self.tctl_offset;
            (t > -40.0 && t < 150.0).then_some(t)
        } else {
            let v = self.exec("ioctl_read_msr", INTEL_PACKAGE_THERM_STATUS)?;
            // Bit 31 (Reading Valid) в IA32_PACKAGE_THERM_STATUS
            if (v & (1 << 31)) == 0 {
                return None;
            }
            let t = self.tjmax - ((v >> 16) & 0x7F) as f32;
            (t > -40.0 && t < 150.0).then_some(t)
        }
    }

    /// Вычисляет реальную динамическую частоту CPU по счётчикам APERF/MPERF на фиксированном ядре 0 (P-core 0).
    pub fn poll_clock(&mut self, s: &mut Snapshot) -> bool {
        if self.base_mhz <= 0.0 {
            return true;
        }
        let prev_aff = unsafe { SetThreadAffinityMask(GetCurrentThread(), 1) };
        if prev_aff == 0 {
            return false;
        }
        let (m_msr, a_msr) = if self.amd { (AMD_MPERF, AMD_APERF) } else { (INTEL_MPERF, INTEL_APERF) };
        let res = (self.exec("ioctl_read_msr", m_msr), self.exec("ioctl_read_msr", a_msr));
        let ps = if res.0.is_some() && res.1.is_some() && self.last_perf.is_none() && !self.amd {
            self.exec("ioctl_read_msr", INTEL_PERF_STATUS)
        } else {
            None
        };
        unsafe {
            let _ = SetThreadAffinityMask(GetCurrentThread(), prev_aff);
        }
        if let (Some(mp), Some(ap)) = res {
            if let Some((pm, pa)) = self.last_perf {
                let dm = mp.wrapping_sub(pm);
                let da = ap.wrapping_sub(pa);
                if dm > 0 && da > 0 {
                    let ghz = (da as f64 / dm as f64) * (self.base_mhz / 1000.0);
                    if ghz > 0.2 && ghz < 10.0 {
                        s.cpu_clock = Some(ghz as f32);
                    }
                }
            } else if let Some(ps) = ps {
                let ratio = ((ps >> 8) & 0xFF) as f32;
                if ratio > 0.0 {
                    s.cpu_clock = Some(ratio * 0.1);
                }
            }
            self.last_perf = Some((mp, ap));
            true
        } else {
            false
        }
    }

    pub fn reset(&mut self) {
        self.last = None;
        self.last_perf = None;
    }

    pub fn poll(&mut self, s: &mut Snapshot, need_temp: bool, need_power: bool) -> bool {
        let mut ok = true;
        if need_temp {
            s.cpu_temp = self.temperature();
            ok &= s.cpu_temp.is_some();
        }
        if need_power && self.energy_unit > 0.0 {
            if let Some(v) = self.exec("ioctl_read_msr", self.energy_msr) {
                let e = v as u32;
                let now = Instant::now();
                if let Some((pe, pt)) = self.last {
                    let dt = now.duration_since(pt).as_secs_f64();
                    if dt > 0.05 && dt < 60.0 {
                        let watts = e.wrapping_sub(pe) as f64 * self.energy_unit / dt;
                        if watts < 1000.0 {
                            s.cpu_power = Some(watts as f32);
                        }
                    }
                }
                self.last = Some((e, now));
            } else {
                ok = false;
            }
        }
        ok
    }
}

impl Drop for CpuSensor {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.h);
        }
    }
}
