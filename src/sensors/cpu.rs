use std::ffi::c_void;
use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::Power::{CallNtPowerInformation, ProcessorInformation, PROCESSOR_POWER_INFORMATION};
use windows::Win32::System::SystemInformation::{GetSystemInfo, GlobalMemoryStatusEx, MEMORYSTATUSEX, SYSTEM_INFO};
use windows::Win32::System::Threading::GetSystemTimes;

use super::Snapshot;

/// Состояние датчика CPU и RAM без PDH (нулевой оверхед по потокам и хэндлам).
pub struct Cpu {
    prev_idle: u64,
    prev_kernel: u64,
    prev_user: u64,
    has_prev: bool,
    power_buf: Vec<PROCESSOR_POWER_INFORMATION>,
}

fn ft_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

impl Cpu {
    pub fn new() -> Cpu {
        let mut si = SYSTEM_INFO::default();
        unsafe {
            GetSystemInfo(&mut si);
        }
        let n = si.dwNumberOfProcessors.max(1) as usize;
        let mut c = Cpu {
            prev_idle: 0,
            prev_kernel: 0,
            prev_user: 0,
            has_prev: false,
            power_buf: vec![PROCESSOR_POWER_INFORMATION::default(); n],
        };
        c.prime();
        c
    }

    pub fn prime(&mut self) {
        let (mut idle, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
        if unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.is_ok() {
            self.prev_idle = ft_u64(idle);
            self.prev_kernel = ft_u64(kernel);
            self.prev_user = ft_u64(user);
            self.has_prev = true;
        }
    }

    fn read_load(&mut self) -> Option<f32> {
        let (mut idle, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
        unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.ok()?;
        let (i, k, u) = (ft_u64(idle), ft_u64(kernel), ft_u64(user));
        let load = if self.has_prev {
            let di = i.saturating_sub(self.prev_idle);
            let dk = k.saturating_sub(self.prev_kernel);
            let du = u.saturating_sub(self.prev_user);
            let total = dk.saturating_add(du);
            (total > 0).then(|| (total.saturating_sub(di) as f64 / total as f64 * 100.0).clamp(0.0, 100.0) as f32)
        } else {
            None
        };
        self.prev_idle = i;
        self.prev_kernel = k;
        self.prev_user = u;
        self.has_prev = true;
        load
    }

    fn read_clock_ghz(&mut self) -> Option<f32> {
        const STATUS_BUFFER_TOO_SMALL: i32 = 0xC000_0023u32 as i32;
        if self.power_buf.is_empty() {
            return None;
        }
        loop {
            let bytes = (self.power_buf.len() * std::mem::size_of::<PROCESSOR_POWER_INFORMATION>()) as u32;
            let st = unsafe {
                CallNtPowerInformation(
                    ProcessorInformation,
                    None,
                    0,
                    Some(self.power_buf.as_mut_ptr() as *mut c_void),
                    bytes,
                )
            };
            if st.0 == STATUS_BUFFER_TOO_SMALL && self.power_buf.len() < 256 {
                let next = (self.power_buf.len() * 2).min(256);
                self.power_buf.resize(next, PROCESSOR_POWER_INFORMATION::default());
                continue;
            }
            if st.0 != 0 {
                return None;
            }
            let max_mhz = self.power_buf.iter().map(|p| p.CurrentMhz).max().unwrap_or(0);
            return (max_mhz > 0).then(|| max_mhz as f32 / 1000.0);
        }
    }

    pub fn poll(&mut self, s: &mut Snapshot, need_load: bool, need_clock: bool, need_ram: bool) {
        if need_load {
            s.cpu_load = self.read_load();
        }
        if need_clock {
            s.cpu_clock = self.read_clock_ghz();
        }
        if need_ram {
            let mut m = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
            unsafe {
                if GlobalMemoryStatusEx(&mut m).is_ok() {
                    let gb = 1024.0 * 1024.0 * 1024.0;
                    s.ram_total = Some((m.ullTotalPhys as f64 / gb) as f32);
                    s.ram_used = Some((m.ullTotalPhys.saturating_sub(m.ullAvailPhys) as f64 / gb) as f32);
                }
            }
        }
    }
}
