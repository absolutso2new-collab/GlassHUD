use windows::core::w;
use windows::Win32::System::Performance::{
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW, PdhOpenQueryW,
    PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA,
};

use super::Snapshot;

/// Запасной системный счётчик VRAM через PDH (создаётся только если ни NVML, ни ADL не отдали vram_used).
pub struct Vram {
    query: PDH_HQUERY,
    counter: PDH_HCOUNTER,
    buf: Vec<u64>,
}

unsafe impl Send for Vram {}

impl Drop for Vram {
    fn drop(&mut self) {
        if !self.query.is_invalid() {
            unsafe {
                let _ = PdhCloseQuery(self.query);
            }
        }
    }
}

impl Vram {
    pub fn new() -> Option<Vram> {
        let mut v = Vram { query: PDH_HQUERY::default(), counter: PDH_HCOUNTER::default(), buf: Vec::new() };
        unsafe {
            if PdhOpenQueryW(None, 0, &mut v.query) != 0 {
                return None;
            }
            if PdhAddEnglishCounterW(v.query, w!("\\GPU Adapter Memory(*)\\Dedicated Usage"), 0, &mut v.counter) != 0 {
                let _ = PdhCloseQuery(v.query);
                v.query = PDH_HQUERY::default();
                return None;
            }
        }
        Some(v)
    }

    pub fn used_gb(&mut self, out: &mut Snapshot) {
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return;
            }
            let mut size = (self.buf.len() * std::mem::size_of::<u64>()) as u32;
            let mut count = 0u32;
            let ptr = if self.buf.is_empty() {
                None
            } else {
                Some(self.buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W)
            };
            let mut r = PdhGetFormattedCounterArrayW(self.counter, PDH_FMT_DOUBLE, &mut size, &mut count, ptr);
            if r == PDH_MORE_DATA {
                let words = (size as usize + 256).div_ceil(std::mem::size_of::<u64>());
                self.buf.resize(words, 0);
                size = (self.buf.len() * std::mem::size_of::<u64>()) as u32;
                count = 0;
                r = PdhGetFormattedCounterArrayW(
                    self.counter,
                    PDH_FMT_DOUBLE,
                    &mut size,
                    &mut count,
                    Some(self.buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W),
                );
            }
            if r != 0 || count == 0 {
                return;
            }
            let max_items =
                (self.buf.len() * std::mem::size_of::<u64>()) / std::mem::size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>();
            let safe_count = (count as usize).min(max_items);
            if safe_count == 0 {
                return;
            }
            let items = std::slice::from_raw_parts(self.buf.as_ptr() as *const PDH_FMT_COUNTERVALUE_ITEM_W, safe_count);
            let max = items
                .iter()
                .filter(|i| i.FmtValue.CStatus == 0 && i.FmtValue.Anonymous.doubleValue.is_finite())
                .map(|i| i.FmtValue.Anonymous.doubleValue)
                .fold(0.0f64, f64::max);
            if max > 0.0 {
                out.vram_used = Some((max / 1073741824.0) as f32);
            }
        }
    }
}
