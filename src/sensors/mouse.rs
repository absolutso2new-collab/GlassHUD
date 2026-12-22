use std::time::{Duration, Instant};

use windows::core::{GUID, PCWSTR};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW,
    SetupDiGetDeviceInterfaceDetailW, SetupDiGetDevicePropertyW, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT,
    GUID_DEVCLASS_BLUETOOTH, GUID_DEVCLASS_HIDCLASS, GUID_DEVCLASS_MOUSE, SP_DEVICE_INTERFACE_DATA,
    SP_DEVICE_INTERFACE_DETAIL_DATA_W, SP_DEVINFO_DATA,
};
use windows::Win32::Devices::HumanInterfaceDevice::{
    HidD_FreePreparsedData, HidD_GetAttributes, HidD_GetFeature, HidD_GetHidGuid, HidD_GetPreparsedData,
    HidD_SetFeature, HidD_SetNumInputBuffers, HidP_GetCaps, HIDD_ATTRIBUTES, HIDP_CAPS, HIDP_STATUS_SUCCESS,
    PHIDP_PREPARSED_DATA,
};
use windows::Win32::Devices::Properties::{
    DEVPKEY_Device_FriendlyName, DEVPROPTYPE, DEVPROP_TYPE_BYTE, DEVPROP_TYPE_STRING, DEVPROP_TYPE_UINT32,
};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, DEVPROPKEY, ERROR_IO_PENDING, GENERIC_READ, GENERIC_WRITE, HANDLE, WAIT_OBJECT_0,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Threading::{CreateEventW, ResetEvent, WaitForSingleObject};

use super::Snapshot;

// ── Vendor IDs & HID constants ────────────────────────────────────────────────
const BEKEN_VID: u16 = 0x1D57;
const BEKEN_USAGE_PAGE: u16 = 0x000A;
const BEKEN_INPUT_LEN: u16 = 5;

const LOGITECH_VID: u16 = 0x046D;
const LOGITECH_USAGE_PAGE: u16 = 0xFF00;
const LOGI_SHORT_ID: u8 = 0x10;
const LOGI_LONG_ID: u8 = 0x11;
const LOGI_SW_ID: u8 = 0x0A; // наш software ID в нижних 4 битах function byte

const RAZER_VID: u16 = 0x1532;
const RAZER_REPORT_LEN: usize = 91; // 1 byte report ID (0x00) + 90 bytes Razer packet

const HID_INPUT_BUFFERS: u32 = 16;
const MAX_DRAIN_PACKETS: u8 = 24;
const DEVICE_CHANGE_DEBOUNCE: Duration = Duration::from_millis(300);
const RESCAN_INTERVAL: Duration = Duration::from_secs(60);
const ACTIVE_POLL_INTERVAL: Duration = Duration::from_secs(60);
const PNP_POLL_INTERVAL: Duration = Duration::from_secs(20);
const STALE_TIMEOUT: Duration = Duration::from_secs(300);
const CANCEL_WAIT_MS: u32 = 500;

const DEVPKEY_BATTERY_LEVEL: DEVPROPKEY =
    DEVPROPKEY { fmtid: GUID::from_u128(0x104ea319_6ee2_4701_bd47_8ddbf425bbe5), pid: 2 };

// ── Overlapped HID helper (zero-CPU, event-driven, safe Drop) ────────────────

struct PendingIo {
    ov: OVERLAPPED,
    buf: [u8; 64],
}

enum ReadStep {
    Ready(usize),
    Pending,
    Disconnected,
}

struct AsyncHid {
    handle: HANDLE,
    event: HANDLE,
    io: Option<Box<PendingIo>>,
    read_len: usize,
    active: bool,
}

impl AsyncHid {
    fn open(path: &[u16], write: bool, read_len: usize) -> Option<Self> {
        let access = if write { GENERIC_READ.0 | GENERIC_WRITE.0 } else { GENERIC_READ.0 };
        let read_len = read_len.clamp(1, 64);
        unsafe {
            let handle = CreateFileW(
                PCWSTR(path.as_ptr()),
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                None,
            )
            .ok()?;
            let _ = HidD_SetNumInputBuffers(handle, HID_INPUT_BUFFERS);
            let Ok(event) = CreateEventW(None, true, false, PCWSTR::null()) else {
                let _ = CloseHandle(handle);
                return None;
            };
            let mut io = Box::new(PendingIo { ov: OVERLAPPED::default(), buf: [0u8; 64] });
            io.ov.hEvent = event;
            Some(AsyncHid { handle, event, io: Some(io), read_len, active: false })
        }
    }

    fn cancel_io(&mut self) {
        if !self.active {
            return;
        }
        let Some(io) = self.io.as_mut() else {
            self.active = false;
            return;
        };
        unsafe {
            let _ = CancelIoEx(self.handle, Some(&io.ov));
            let wait = WaitForSingleObject(self.event, CANCEL_WAIT_MS);
            if wait == WAIT_OBJECT_0 {
                let mut got = 0u32;
                let _ = GetOverlappedResult(self.handle, &io.ov, &mut got, false);
            } else {
                // Драйвер завис на IRP: намеренно не освобождаем буфер, чтобы ядро не записало в freed memory.
                if let Some(leaked) = self.io.take() {
                    std::mem::forget(leaked);
                }
            }
        }
        self.active = false;
    }

    fn ensure_reading(&mut self) -> ReadStep {
        if self.active {
            return self.check_pending();
        }
        self.start_read()
    }

    fn start_read(&mut self) -> ReadStep {
        let Some(io) = self.io.as_mut() else {
            return ReadStep::Disconnected;
        };
        unsafe {
            let _ = ResetEvent(self.event);
            io.ov = OVERLAPPED { hEvent: self.event, ..Default::default() };
            let mut read = 0u32;
            let res = ReadFile(
                self.handle,
                Some(&mut io.buf[..self.read_len]),
                Some(&mut read),
                Some(&mut io.ov),
            );
            if res.is_ok() {
                self.active = false;
                ReadStep::Ready(read as usize)
            } else if GetLastError() == ERROR_IO_PENDING {
                self.active = true;
                ReadStep::Pending
            } else {
                self.active = false;
                ReadStep::Disconnected
            }
        }
    }

    fn check_pending(&mut self) -> ReadStep {
        if !self.active {
            return self.start_read();
        }
        let Some(io) = self.io.as_mut() else {
            return ReadStep::Disconnected;
        };
        unsafe {
            if WaitForSingleObject(self.event, 0) != WAIT_OBJECT_0 {
                return ReadStep::Pending;
            }
            let mut read = 0u32;
            let ok = GetOverlappedResult(self.handle, &io.ov, &mut read, false).is_ok();
            self.active = false;
            if ok {
                ReadStep::Ready(read as usize)
            } else {
                ReadStep::Disconnected
            }
        }
    }

    /// Вычитывает ВСЕ готовые пакеты из очереди HID и оставляет ровно один новый overlapped ReadFile активным.
    fn drain<F: FnMut(&[u8])>(&mut self, mut on_packet: F) -> bool {
        for _ in 0..MAX_DRAIN_PACKETS {
            match self.ensure_reading() {
                ReadStep::Ready(len) => {
                    if let Some(io) = self.io.as_ref() {
                        let n = len.min(io.buf.len());
                        on_packet(&io.buf[..n]);
                    }
                }
                ReadStep::Pending => return true,
                ReadStep::Disconnected => return false,
            }
        }
        // Оставляем активный ReadFile для мгновенного пробуждения при следующем пакете.
        !matches!(self.ensure_reading(), ReadStep::Disconnected)
    }

    fn write_report(&self, data: &[u8]) -> bool {
        unsafe {
            let Ok(ev) = CreateEventW(None, true, false, PCWSTR::null()) else {
                return false;
            };
            let mut ov = OVERLAPPED { hEvent: ev, ..Default::default() };
            let mut written = 0u32;
            let ok = match WriteFile(self.handle, Some(data), Some(&mut written), Some(&mut ov)) {
                Ok(()) => true,
                Err(_) if GetLastError() == ERROR_IO_PENDING => {
                    if WaitForSingleObject(ev, 250) == WAIT_OBJECT_0 {
                        GetOverlappedResult(self.handle, &ov, &mut written, false).is_ok()
                    } else {
                        let _ = CancelIoEx(self.handle, Some(&ov));
                        let _ = WaitForSingleObject(ev, 250);
                        false
                    }
                }
                Err(_) => false,
            };
            let _ = CloseHandle(ev);
            ok
        }
    }

    /// Синхронный запрос-ответ (используется только при подключении / раз в 60с для Logitech).
    fn exchange(&mut self, req: &[u8], timeout_ms: u32, mut matches: impl FnMut(&[u8]) -> bool) -> Option<Vec<u8>> {
        self.cancel_io();
        if !self.write_report(req) {
            return None;
        }
        let deadline = Instant::now() + Duration::from_millis(timeout_ms as u64);
        for _ in 0..16 {
            let step = self.start_read();
            let len = match step {
                ReadStep::Ready(n) => n,
                ReadStep::Pending => {
                    let rem = deadline.saturating_duration_since(Instant::now()).as_millis() as u32;
                    if rem == 0 {
                        self.cancel_io();
                        return None;
                    }
                    unsafe {
                        if WaitForSingleObject(self.event, rem) != WAIT_OBJECT_0 {
                            self.cancel_io();
                            return None;
                        }
                    }
                    match self.check_pending() {
                        ReadStep::Ready(n) => n,
                        _ => return None,
                    }
                }
                ReadStep::Disconnected => return None,
            };
            if let Some(io) = self.io.as_ref() {
                let slice = &io.buf[..len.min(io.buf.len())];
                if matches(slice) {
                    return Some(slice.to_vec());
                }
            }
        }
        None
    }
}

impl Drop for AsyncHid {
    fn drop(&mut self) {
        self.cancel_io();
        unsafe {
            if !self.event.is_invalid() {
                let _ = CloseHandle(self.event);
            }
            if !self.handle.is_invalid() {
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

// ── 1. Beken / Xenta 2.4G (VID 0x1D57) ───────────────────────────────────────

fn decode_beken_level(raw: u8, scale10: bool) -> Option<f32> {
    if scale10 {
        (1..=10).contains(&raw).then(|| (raw as f32) * 10.0)
    } else {
        (1..=100).contains(&raw).then_some(raw as f32)
    }
}

/// Разбирает 5-байтовый HID-отчёт Beken/Xenta 2.4G: `[0x03, model, event, status, level]`.
pub fn parse_beken_report(buf: &[u8]) -> Option<(Option<f32>, bool)> {
    if buf.len() < 5 || buf[0] != 0x03 {
        return None;
    }
    let (model, event, status, raw) = (buf[1], buf[2], buf[3], buf[4]);
    if event != 0x40 && event != 0x41 {
        return None;
    }
    let scale10 = matches!(model, 0x10 | 0x4D | 0x85);
    let max_raw = if scale10 { 10 } else { 100 };
    match status {
        0x02 => Some((Some(100.0), true)),
        0x03 => {
            if raw == 0 {
                Some((None, true))
            } else if raw <= max_raw {
                Some((decode_beken_level(raw, scale10), true))
            } else {
                None
            }
        }
        0x01 => decode_beken_level(raw, scale10).map(|pct| (Some(pct), false)),
        0x00 => {
            if raw == 0 {
                Some((None, false))
            } else if raw <= max_raw {
                Some((decode_beken_level(raw, scale10), false))
            } else {
                None
            }
        }
        _ => None,
    }
}

#[cfg(test)]
fn latest_beken_report<'a>(frames: impl IntoIterator<Item = &'a [u8]>) -> Option<(Option<f32>, bool)> {
    let mut best = None;
    for frame in frames {
        if let Some(parsed) = parse_beken_report(frame) {
            best = Some(parsed);
        }
    }
    best
}

// ── 2. Logitech HID++ 2.0 (VID 0x046D) ───────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum LogiFeatKind {
    Unified, // 0x1004 UNIFIED_BATTERY
    Status,  // 0x1000 BATTERY_STATUS
    Voltage, // 0x1001 BATTERY_VOLTAGE
}

struct LogitechConn {
    hid: AsyncHid,
    long_report: bool,
    dev_idx: u8,
    feat_idx: u8,
    kind: LogiFeatKind,
    next_active_poll: Instant,
}

fn logi_make_req(long: bool, dev_idx: u8, feat_idx: u8, func: u8, p0: u8, p1: u8) -> Vec<u8> {
    let mut buf = vec![0u8; if long { 20 } else { 7 }];
    buf[0] = if long { LOGI_LONG_ID } else { LOGI_SHORT_ID };
    buf[1] = dev_idx;
    buf[2] = feat_idx;
    buf[3] = (func << 4) | LOGI_SW_ID;
    buf[4] = p0;
    buf[5] = p1;
    buf
}

/// Перевод напряжения LiPo/Li-Ion батареи (mV) в проценты (стандартная кривая Logitech HID++ 0x1001).
fn lipo_mv_to_pct(mv: u16) -> f32 {
    const TABLE: [(u16, f32); 11] = [
        (4186, 100.0),
        (4067, 90.0),
        (3989, 80.0),
        (3922, 70.0),
        (3859, 60.0),
        (3811, 50.0),
        (3778, 40.0),
        (3751, 30.0),
        (3717, 20.0),
        (3671, 10.0),
        (3500, 0.0),
    ];
    if mv >= TABLE[0].0 {
        return 100.0;
    }
    if mv <= TABLE[TABLE.len() - 1].0 {
        return 0.0;
    }
    for w in TABLE.windows(2) {
        let (hi_mv, hi_p) = w[0];
        let (lo_mv, lo_p) = w[1];
        if mv >= lo_mv {
            let t = (mv - lo_mv) as f32 / (hi_mv - lo_mv) as f32;
            return (lo_p + t * (hi_p - lo_p)).round().clamp(0.0, 100.0);
        }
    }
    0.0
}

fn parse_logitech_battery(kind: LogiFeatKind, payload: &[u8]) -> Option<(Option<f32>, bool)> {
    if payload.len() < 3 {
        return None;
    }
    match kind {
        LogiFeatKind::Unified => {
            // 0x1004: [soc (0..=100), level_flags, charging_status]
            let soc = payload[0];
            let status = payload[2];
            let charging = matches!(status, 1..=4); // 1=charging, 2=slow, 3=complete, 4=fast
            let pct = if (1..=100).contains(&soc) {
                Some(soc as f32)
            } else if status == 3 {
                Some(100.0)
            } else {
                // Fallback по битовой маске уровня (payload[1]: bit3=full, bit2=good, bit1=low, bit0=critical)
                match payload[1] {
                    x if x & 8 != 0 => Some(90.0),
                    x if x & 4 != 0 => Some(50.0),
                    x if x & 2 != 0 => Some(20.0),
                    x if x & 1 != 0 => Some(5.0),
                    _ => None,
                }
            };
            Some((pct, charging))
        }
        LogiFeatKind::Status => {
            // 0x1000: [discharge_level (0..=100), next_level, status]
            let level = payload[0];
            let status = payload[2];
            let charging = matches!(status, 1..=4);
            let pct = if (1..=100).contains(&level) {
                Some(level as f32)
            } else if status == 3 {
                Some(100.0)
            } else {
                None
            };
            Some((pct, charging))
        }
        LogiFeatKind::Voltage => {
            // 0x1001: [mv_hi, mv_lo, flags] (bit 7 = external power / charging)
            let mv = u16::from_be_bytes([payload[0], payload[1]]);
            if !(2800..=4500).contains(&mv) {
                return None;
            }
            let charging = (payload[2] & 0x80) != 0;
            Some((Some(lipo_mv_to_pct(mv)), charging))
        }
    }
}

impl LogitechConn {
    fn probe(path: &[u16], long_report: bool) -> Option<(Self, Option<f32>, bool)> {
        let read_len = if long_report { 20 } else { 7 };
        let mut hid = AsyncHid::open(path, true, read_len)?;

        // Проверяем direct/Lightspeed (0xFF), затем слоты ресивера 1..=6.
        const FEATURES: [(u16, LogiFeatKind); 3] = [
            (0x1004, LogiFeatKind::Unified),
            (0x1000, LogiFeatKind::Status),
            (0x1001, LogiFeatKind::Voltage),
        ];
        for dev_idx in [0xFFu8, 1, 2, 3, 4, 5, 6] {
            for (feat_id, kind) in FEATURES {
                let hi = (feat_id >> 8) as u8;
                let lo = (feat_id & 0xFF) as u8;
                let req = logi_make_req(long_report, dev_idx, 0x00, 0x00, hi, lo);
                let resp = hid.exchange(&req, 90, |r| {
                    r.len() >= 5
                        && (r[0] == LOGI_SHORT_ID || r[0] == LOGI_LONG_ID)
                        && r[1] == dev_idx
                        && (r[2] == 0x00 || r[2] == 0x8F || r[2] == 0xFF)
                        && (r[3] & 0x0F) == LOGI_SW_ID
                });
                let Some(resp) = resp else {
                    // Устройство по этому dev_idx не ответило — переходим к следующему индексу.
                    break;
                };
                // HID++ error (0x8F / 0xFF)
                if resp[2] == 0x8F || resp[2] == 0xFF {
                    break;
                }
                let feat_idx = resp[4];
                if feat_idx == 0 {
                    continue;
                }
                let mut conn = LogitechConn {
                    hid,
                    long_report,
                    dev_idx,
                    feat_idx,
                    kind,
                    next_active_poll: Instant::now() + ACTIVE_POLL_INTERVAL,
                };
                let reading = conn.query_now();
                let _ = conn.hid.ensure_reading();
                let (pct, chg) = reading.unwrap_or((None, false));
                return Some((conn, pct, chg));
            }
        }
        None
    }

    fn query_now(&mut self) -> Option<(Option<f32>, bool)> {
        let func = match self.kind {
            LogiFeatKind::Unified => 0x01, // get_status
            LogiFeatKind::Status | LogiFeatKind::Voltage => 0x00,
        };
        let req = logi_make_req(self.long_report, self.dev_idx, self.feat_idx, func, 0, 0);
        let dev_idx = self.dev_idx;
        let feat_idx = self.feat_idx;
        let resp = self.hid.exchange(&req, 120, |r| {
            r.len() >= 7
                && (r[0] == LOGI_SHORT_ID || r[0] == LOGI_LONG_ID)
                && r[1] == dev_idx
                && r[2] == feat_idx
                && (r[3] & 0x0F) == LOGI_SW_ID
        })?;
        parse_logitech_battery(self.kind, &resp[4..])
    }

    fn poll(&mut self, now: Instant) -> (Option<(Option<f32>, bool)>, bool) {
        let mut latest = None;
        let dev_idx = self.dev_idx;
        let feat_idx = self.feat_idx;
        let kind = self.kind;
        let alive = self.hid.drain(|pkt| {
            if pkt.len() >= 7
                && (pkt[0] == LOGI_SHORT_ID || pkt[0] == LOGI_LONG_ID)
                && pkt[1] == dev_idx
                && pkt[2] == feat_idx
            {
                if let Some(parsed) = parse_logitech_battery(kind, &pkt[4..]) {
                    latest = Some(parsed);
                }
            }
        });
        if !alive {
            return (latest, false);
        }
        if latest.is_some() {
            self.next_active_poll = now + ACTIVE_POLL_INTERVAL;
            return (latest, true);
        }
        if now >= self.next_active_poll {
            self.next_active_poll = now + ACTIVE_POLL_INTERVAL;
            latest = self.query_now();
            let ok = !matches!(self.hid.ensure_reading(), ReadStep::Disconnected);
            return (latest, ok);
        }
        (None, true)
    }
}

// ── 3. Razer Wireless (VID 0x1532, 90-byte Feature Report) ───────────────────

fn razer_checksum(report: &[u8; RAZER_REPORT_LEN]) -> u8 {
    let mut crc = 0u8;
    for &b in &report[3..89] {
        crc ^= b;
    }
    crc
}

fn razer_feature_query(path: &[u16], cmd_id: u8, tx_id: u8) -> Option<u8> {
    let mut req = [0u8; RAZER_REPORT_LEN];
    // req[0] = 0x00 (HID report ID)
    // req[1] = status (0x00 = new command)
    req[2] = tx_id; // transaction_id (0x1F / 0x3F / 0xFF)
    req[6] = 0x02; // data_size
    req[7] = 0x07; // command_class = power
    req[8] = cmd_id; // 0x80 = get battery, 0x84 = get charging
    req[89] = razer_checksum(&req);

    unsafe {
        let h = CreateFileW(
            PCWSTR(path.as_ptr()),
            GENERIC_READ.0 | GENERIC_WRITE.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            Default::default(),
            None,
        )
        .ok()?;
        let set_ok = HidD_SetFeature(h, req.as_ptr() as *const _, req.len() as u32);
        let mut out = None;
        if set_ok {
            std::thread::sleep(Duration::from_millis(8));
            let mut resp = [0u8; RAZER_REPORT_LEN];
            if HidD_GetFeature(h, resp.as_mut_ptr() as *mut _, resp.len() as u32)
                && resp[1] == 0x02 // successful
                && resp[7] == 0x07
                && resp[8] == cmd_id
            {
                out = Some(resp[10]);
            }
        }
        let _ = CloseHandle(h);
        out
    }
}

struct RazerConn {
    path: Vec<u16>,
    tx_id: u8,
    next_poll: Instant,
}

impl RazerConn {
    fn probe(path: &[u16]) -> Option<(Self, Option<f32>, bool)> {
        for tx_id in [0x1Fu8, 0x3F, 0xFF] {
            if let Some(raw_bat) = razer_feature_query(path, 0x80, tx_id) {
                let pct = ((raw_bat as f32 / 255.0) * 100.0).round().clamp(0.0, 100.0);
                let charging = razer_feature_query(path, 0x84, tx_id).is_some_and(|v| v != 0);
                let conn = RazerConn {
                    path: path.to_vec(),
                    tx_id,
                    next_poll: Instant::now() + ACTIVE_POLL_INTERVAL,
                };
                return Some((conn, Some(pct), charging));
            }
        }
        None
    }

    fn poll(&mut self, now: Instant) -> (Option<(Option<f32>, bool)>, bool) {
        if now < self.next_poll {
            return (None, true);
        }
        self.next_poll = now + ACTIVE_POLL_INTERVAL;
        let Some(raw_bat) = razer_feature_query(&self.path, 0x80, self.tx_id) else {
            return (None, false);
        };
        let pct = ((raw_bat as f32 / 255.0) * 100.0).round().clamp(0.0, 100.0);
        let charging = razer_feature_query(&self.path, 0x84, self.tx_id).is_some_and(|v| v != 0);
        (Some((Some(pct), charging)), true)
    }
}

// ── 4. HID Enumeration (единый проход для Beken / Logitech / Razer) ──────────

struct HidCandidates {
    beken: Vec<(u16, Vec<u16>)>,
    logitech: Vec<(bool, Vec<u16>)>, // (long_report, path)
    razer: Vec<Vec<u16>>,
}

fn scan_hid_candidates() -> HidCandidates {
    let mut out = HidCandidates { beken: Vec::new(), logitech: Vec::new(), razer: Vec::new() };
    unsafe {
        let hid_guid = HidD_GetHidGuid();
        let Ok(dev_set) = SetupDiGetClassDevsW(
            Some(&hid_guid),
            PCWSTR::null(),
            None,
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        ) else {
            return out;
        };

        let mut scratch: Vec<u32> = Vec::new();
        let detail_offset = std::mem::offset_of!(SP_DEVICE_INTERFACE_DETAIL_DATA_W, DevicePath);
        let mut iface = SP_DEVICE_INTERFACE_DATA {
            cbSize: std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
            ..Default::default()
        };
        let mut idx = 0u32;
        while SetupDiEnumDeviceInterfaces(dev_set, None, &hid_guid, idx, &mut iface).is_ok() {
            idx += 1;
            let mut req = 0u32;
            let _ = SetupDiGetDeviceInterfaceDetailW(dev_set, &iface, None, 0, Some(&mut req), None);
            if (req as usize) <= detail_offset + 2 {
                continue;
            }
            scratch.resize((req as usize).div_ceil(4), 0);
            let detail = scratch.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
            (*detail).cbSize = if std::mem::size_of::<usize>() == 8 { 8 } else { 6 };
            if SetupDiGetDeviceInterfaceDetailW(dev_set, &iface, Some(detail), req, None, None).is_err() {
                continue;
            }
            let path_ptr = std::ptr::addr_of!((*detail).DevicePath) as *const u16;
            let max_u16 = (req as usize - detail_offset) / 2;
            let raw_slice = std::slice::from_raw_parts(path_ptr, max_u16);
            let nul = raw_slice.iter().position(|&c| c == 0).unwrap_or(max_u16);
            let slice = &raw_slice[..nul];

            // Быстрый префильтр по VID в пути устройства, чтобы не открывать лишние HID-хэндлы.
            let maybe_beken = contains_ascii_ci(slice, b"vid_1d57");
            let maybe_logi = contains_ascii_ci(slice, b"vid_046d");
            let maybe_razer = contains_ascii_ci(slice, b"vid_1532");
            if !maybe_beken && !maybe_logi && !maybe_razer {
                continue;
            }

            let Ok(h) = CreateFileW(
                PCWSTR(path_ptr),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                Default::default(),
                None,
            ) else {
                continue;
            };
            let mut attr = HIDD_ATTRIBUTES {
                Size: std::mem::size_of::<HIDD_ATTRIBUTES>() as u32,
                ..Default::default()
            };
            if HidD_GetAttributes(h, &mut attr) {
                let mut pp = PHIDP_PREPARSED_DATA::default();
                if HidD_GetPreparsedData(h, &mut pp) {
                    let mut caps = HIDP_CAPS::default();
                    if HidP_GetCaps(pp, &mut caps) == HIDP_STATUS_SUCCESS {
                        let make_path = || {
                            let mut p = Vec::with_capacity(nul + 1);
                            p.extend_from_slice(slice);
                            p.push(0);
                            p
                        };
                        if attr.VendorID == BEKEN_VID
                            && caps.UsagePage == BEKEN_USAGE_PAGE
                            && caps.InputReportByteLength == BEKEN_INPUT_LEN
                        {
                            out.beken.push((attr.ProductID, make_path()));
                        } else if attr.VendorID == LOGITECH_VID && caps.UsagePage == LOGITECH_USAGE_PAGE {
                            if caps.InputReportByteLength == 20 && caps.OutputReportByteLength == 20 {
                                out.logitech.push((true, make_path()));
                            } else if caps.InputReportByteLength == 7 && caps.OutputReportByteLength == 7 {
                                out.logitech.push((false, make_path()));
                            }
                        } else if attr.VendorID == RAZER_VID && caps.FeatureReportByteLength as usize == RAZER_REPORT_LEN {
                            out.razer.push(make_path());
                        }
                    }
                    let _ = HidD_FreePreparsedData(pp);
                }
            }
            let _ = CloseHandle(h);
        }
        let _ = SetupDiDestroyDeviceInfoList(dev_set);
    }
    out.beken.sort_by_key(|(pid, _)| if *pid == 0xFA60 { 1u8 } else { 0u8 });
    // Для Logitech предпочитаем 20-byte Long Report (HID++ 2.0).
    out.logitech.sort_by_key(|(long, _)| if *long { 0u8 } else { 1u8 });
    out
}

fn contains_ascii_ci(haystack: &[u16], needle: &[u8]) -> bool {
    if needle.is_empty() || haystack.len() < needle.len() {
        return false;
    }
    haystack.windows(needle.len()).any(|w| {
        w.iter()
            .zip(needle.iter())
            .all(|(&a, &b)| (a <= 0x7F) && (a as u8).to_ascii_lowercase() == b.to_ascii_lowercase())
    })
}

// ── 5. Universal Windows PnP / Bluetooth LE fallback ─────────────────────────

fn is_likely_mouse_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    const NON_MOUSE: &[&str] = &[
        "keyboard", "клавиатур", "headset", "headphone", "earbud", "airpod", "buds", "controller",
        "gamepad", "геймпад", "xbox", "dualsense", "dualshock", "audio", "speaker", "наушник",
        "pen", "stylus", "watch", "phone", "trackpad", "touchpad",
    ];
    if NON_MOUSE.iter().any(|k| lower.contains(k)) {
        return false;
    }
    const MOUSE_HINTS: &[&str] = &[
        "mouse", "мышь", "trackball", "superlight", "viper", "deathadder", "basilisk", "orochi",
        "pulsar", "lamzu", "beast", "mx master", "mx anywhere", "aerox", "rival", "sensei",
        "g305", "g502", "g703", "g903", "g pro", "harpe", "keris", "gladius", "naga", "cobra",
        "scimitar", "katar", "dark core", "ironclaw", "model o", "model d", "vgn", "atk", "zaopin",
        "incott", "darmoshark", "keychron m", "magic mouse",
    ];
    if MOUSE_HINTS.iter().any(|k| lower.contains(k)) {
        return true;
    }
    // Если нет ни одного явного не-мышиного маркера в HIDCLASS/BLUETOOTH, для безопасности принимаем только если есть хинт.
    false
}

fn read_pnp_battery_for_class(class_guid: &GUID, filter_name: bool) -> Option<f32> {
    unsafe {
        let dev_set = SetupDiGetClassDevsW(Some(class_guid), PCWSTR::null(), None, DIGCF_PRESENT).ok()?;
        let mut dev_info = SP_DEVINFO_DATA {
            cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
            ..Default::default()
        };
        let mut idx = 0u32;
        let mut result: Option<f32> = None;

        while SetupDiEnumDeviceInfo(dev_set, idx, &mut dev_info).is_ok() {
            idx += 1;
            let mut prop_type = DEVPROPTYPE::default();
            let mut raw_pct = [0u8; 16];
            let mut req = 0u32;
            if SetupDiGetDevicePropertyW(
                dev_set,
                &dev_info,
                &DEVPKEY_BATTERY_LEVEL,
                &mut prop_type,
                Some(&mut raw_pct),
                Some(&mut req),
                0,
            )
            .is_err()
            {
                continue;
            }
            let val = if prop_type == DEVPROP_TYPE_BYTE && req >= 1 {
                raw_pct[0] as f32
            } else if prop_type == DEVPROP_TYPE_UINT32 && req >= 4 {
                u32::from_le_bytes([raw_pct[0], raw_pct[1], raw_pct[2], raw_pct[3]]) as f32
            } else {
                continue;
            };
            if !(0.0..=100.0).contains(&val) {
                continue;
            }
            if filter_name {
                let mut name_buf = [0u8; 512];
                let mut ntype = DEVPROPTYPE::default();
                let mut nreq = 0u32;
                if SetupDiGetDevicePropertyW(
                    dev_set,
                    &dev_info,
                    &DEVPKEY_Device_FriendlyName,
                    &mut ntype,
                    Some(&mut name_buf),
                    Some(&mut nreq),
                    0,
                )
                .is_err()
                    || ntype != DEVPROP_TYPE_STRING
                    || nreq < 2
                {
                    continue;
                }
                let max_u16 = (nreq as usize / 2).min(256);
                let mut wchars = Vec::with_capacity(max_u16);
                for ch in name_buf[..max_u16 * 2].as_chunks::<2>().0 {
                    let v = u16::from_le_bytes([ch[0], ch[1]]);
                    if v == 0 {
                        break;
                    }
                    wchars.push(v);
                }
                let name = String::from_utf16_lossy(&wchars);
                if !is_likely_mouse_name(&name) {
                    continue;
                }
            }
            result = Some(val);
            break;
        }
        let _ = SetupDiDestroyDeviceInfoList(dev_set);
        result
    }
}

fn poll_pnp_battery() -> Option<f32> {
    read_pnp_battery_for_class(&GUID_DEVCLASS_MOUSE, false)
        .or_else(|| read_pnp_battery_for_class(&GUID_DEVCLASS_HIDCLASS, true))
        .or_else(|| read_pnp_battery_for_class(&GUID_DEVCLASS_BLUETOOTH, true))
}

// ── 6. Единый менеджер MouseBattery ──────────────────────────────────────────

enum Backend {
    None { next_scan: Instant },
    Beken { hid: AsyncHid },
    Logitech(LogitechConn),
    Razer(RazerConn),
    Pnp { next_poll: Instant },
}

pub struct MouseBattery {
    backend: Backend,
    last_pct: Option<f32>,
    last_charging: bool,
    last_update: Option<Instant>,
    recheck_at: Option<Instant>,
}

impl MouseBattery {
    pub fn new() -> Self {
        MouseBattery {
            backend: Backend::None { next_scan: Instant::now() },
            last_pct: None,
            last_charging: false,
            last_update: None,
            recheck_at: None,
        }
    }

    /// Возвращает event HANDLE активного overlapped HID-чтения для мгновенного пробуждения потока датчиков.
    pub fn wait_handle(&self) -> Option<HANDLE> {
        match &self.backend {
            Backend::Beken { hid } if hid.active => Some(hid.event),
            Backend::Logitech(l) if l.hid.active => Some(l.hid.event),
            _ => None,
        }
    }

    pub fn invalidate_on_device_change(&mut self) {
        // Если уже есть живой event-driven Beken/Logitech хэндл, не рвём его зря —
        // реальное отключение само придёт мгновенно как Disconnected на ReadFile.
        if matches!(self.backend, Backend::None { .. } | Backend::Pnp { .. } | Backend::Razer(_)) {
            self.recheck_at = Some(Instant::now() + DEVICE_CHANGE_DEBOUNCE);
        }
    }

    fn apply_reading(&mut self, pct: Option<f32>, charging: bool, now: Instant) {
        if let Some(p) = pct {
            self.last_pct = Some(p.clamp(0.0, 100.0));
        }
        self.last_charging = charging;
        self.last_update = Some(now);
    }

    fn clear_reading(&mut self) {
        self.last_pct = None;
        self.last_charging = false;
        self.last_update = None;
    }

    fn discover(&mut self, now: Instant) {
        let cands = scan_hid_candidates();

        // 1. Beken / Xenta 2.4G (пассивный event-driven)
        for (_, path) in cands.beken {
            if let Some(mut hid) = AsyncHid::open(&path, false, BEKEN_INPUT_LEN as usize) {
                let mut got = None;
                let alive = hid.drain(|pkt| {
                    if let Some(parsed) = parse_beken_report(pkt) {
                        got = Some(parsed);
                    }
                });
                if alive {
                    if let Some((pct, chg)) = got {
                        self.apply_reading(pct, chg, now);
                    }
                    self.backend = Backend::Beken { hid };
                    return;
                }
            }
        }

        // 2. Logitech HID++ 2.0 (запрос при подключении + пассивный event-driven broadcast)
        for (long, path) in cands.logitech {
            if let Some((conn, pct, chg)) = LogitechConn::probe(&path, long) {
                if pct.is_some() || chg {
                    self.apply_reading(pct, chg, now);
                }
                self.backend = Backend::Logitech(conn);
                return;
            }
        }

        // 3. Razer Wireless (редкий Feature Report)
        for path in cands.razer {
            if let Some((conn, pct, chg)) = RazerConn::probe(&path) {
                if pct.is_some() || chg {
                    self.apply_reading(pct, chg, now);
                }
                self.backend = Backend::Razer(conn);
                return;
            }
        }

        // 4. Universal Windows PnP / Bluetooth LE
        if let Some(pct) = poll_pnp_battery() {
            self.apply_reading(Some(pct), false, now);
            self.backend = Backend::Pnp { next_poll: now + PNP_POLL_INTERVAL };
            return;
        }

        self.clear_reading();
        self.backend = Backend::None { next_scan: now + RESCAN_INTERVAL };
    }

    pub fn poll(&mut self, s: &mut Snapshot) {
        let now = Instant::now();

        if let Some(at) = self.recheck_at {
            if now >= at {
                self.recheck_at = None;
                self.discover(now);
            }
        }

        let mut disconnected = false;
        let mut got_reading: Option<(Option<f32>, bool)> = None;

        match &mut self.backend {
            Backend::Beken { hid } => {
                let alive = hid.drain(|pkt| {
                    if let Some(parsed) = parse_beken_report(pkt) {
                        got_reading = Some(parsed);
                    }
                });
                if !alive {
                    disconnected = true;
                }
            }
            Backend::Logitech(conn) => {
                let (reading, alive) = conn.poll(now);
                got_reading = reading;
                if !alive {
                    disconnected = true;
                }
            }
            Backend::Razer(conn) => {
                let (reading, alive) = conn.poll(now);
                got_reading = reading;
                if !alive {
                    disconnected = true;
                }
            }
            Backend::Pnp { next_poll } => {
                if now >= *next_poll {
                    if let Some(pct) = poll_pnp_battery() {
                        got_reading = Some((Some(pct), false));
                        *next_poll = now + PNP_POLL_INTERVAL;
                    } else {
                        disconnected = true;
                    }
                }
            }
            Backend::None { next_scan } => {
                if now >= *next_scan {
                    self.discover(now);
                }
            }
        }

        if let Some((pct, chg)) = got_reading {
            self.apply_reading(pct, chg, now);
        }

        if disconnected {
            self.clear_reading();
            self.discover(now);
        } else if let Some(last) = self.last_update {
            // Если мышь давно уснула и не шлёт пакеты > STALE_TIMEOUT (для Beken — сбрасываем устаревший заряд).
            if matches!(self.backend, Backend::Beken { .. }) && now.duration_since(last) > STALE_TIMEOUT {
                self.clear_reading();
            }
        }

        s.mouse_battery = self.last_pct;
        s.mouse_charging = self.last_charging;
    }

    pub fn diagnose(s: &mut Snapshot) -> String {
        let mut m = MouseBattery::new();
        m.poll(s);
        let kind = match &m.backend {
            Backend::Beken { .. } => "Beken 2.4G HID",
            Backend::Logitech(l) => match l.kind {
                LogiFeatKind::Unified => "Logitech HID++ 2.0 (UnifiedBattery 0x1004)",
                LogiFeatKind::Status => "Logitech HID++ 2.0 (BatteryStatus 0x1000)",
                LogiFeatKind::Voltage => "Logitech HID++ 2.0 (BatteryVoltage 0x1001)",
            },
            Backend::Razer(_) => "Razer Wireless HID",
            Backend::Pnp { .. } => "Windows PnP / Bluetooth LE",
            Backend::None { .. } => "none",
        };
        format!(
            "MouseBattery: backend={kind} | pct={:?} | charging={}",
            s.mouse_battery, s.mouse_charging
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{
        contains_ascii_ci, is_likely_mouse_name, latest_beken_report, lipo_mv_to_pct, parse_beken_report,
        parse_logitech_battery, razer_checksum, LogiFeatKind, RAZER_REPORT_LEN,
    };

    #[test]
    fn parse_beken_packets() {
        assert_eq!(parse_beken_report(&[0x03, 0x10, 0x40, 0x01, 0x05]), Some((Some(50.0), false)));
        assert_eq!(parse_beken_report(&[0x03, 0x10, 0x40, 0x01, 0x09]), Some((Some(90.0), false)));
        assert_eq!(parse_beken_report(&[0x03, 0x4D, 0x40, 0x01, 0x08]), Some((Some(80.0), false)));
        assert_eq!(parse_beken_report(&[0x03, 0x85, 0x40, 0x02, 0x00]), Some((Some(100.0), true)));
        assert_eq!(parse_beken_report(&[0x03, 0x55, 0x40, 0x01, 0x4B]), Some((Some(75.0), false)));
        assert_eq!(parse_beken_report(&[0x03, 0xA9, 0x41, 0x03, 0x32]), Some((Some(50.0), true)));
        assert_eq!(parse_beken_report(&[0x03, 0x10, 0x40, 0x03, 0x00]), Some((None, true)));
        assert_eq!(parse_beken_report(&[0x03, 0x10, 0x40, 0x00, 0x09]), Some((Some(90.0), false)));
        assert_eq!(parse_beken_report(&[0x03, 0x10, 0x40, 0x00, 0x00]), Some((None, false)));
        assert_eq!(parse_beken_report(&[0x03, 0x55, 0x40, 0x00, 0x3C]), Some((Some(60.0), false)));
        // Ложный ноль при разряде и мусорные raw > max отклоняются
        assert_eq!(parse_beken_report(&[0x03, 0x10, 0x40, 0x01, 0x00]), None);
        assert_eq!(parse_beken_report(&[0x03, 0x10, 0x40, 0x03, 0xFF]), None);
        assert_eq!(parse_beken_report(&[0x03, 0x10, 0x40, 0x00, 0x0B]), None);
        assert_eq!(parse_beken_report(&[0x02, 0x10, 0x40, 0x01, 0x05]), None);
        assert_eq!(parse_beken_report(&[0x03, 0x10, 0x50, 0x00, 0x06]), None);
        assert_eq!(parse_beken_report(&[0x03, 0x10, 0x40, 0x01]), None);
    }

    #[test]
    fn latest_beken_report_picks_freshest() {
        let frames: [&[u8]; 4] = [
            &[0x03, 0x10, 0x40, 0x01, 0x09],
            &[0x03, 0x10, 0x50, 0x00, 0x06],
            &[0x03, 0x10, 0x40, 0x01, 0x08],
            &[0x03, 0x00, 0x10, 0x03, 0x00],
        ];
        assert_eq!(latest_beken_report(frames), Some((Some(80.0), false)));
    }

    #[test]
    fn parse_logitech_protocols() {
        assert_eq!(parse_logitech_battery(LogiFeatKind::Unified, &[75, 0x04, 0x00]), Some((Some(75.0), false)));
        assert_eq!(parse_logitech_battery(LogiFeatKind::Unified, &[80, 0x04, 0x01]), Some((Some(80.0), true)));
        assert_eq!(parse_logitech_battery(LogiFeatKind::Status, &[60, 50, 0x00]), Some((Some(60.0), false)));
        let (pct, chg) = parse_logitech_battery(LogiFeatKind::Voltage, &[0x0F, 0xA0, 0x80]).unwrap(); // 4000 mV
        assert!(chg);
        assert!(pct.unwrap() > 75.0 && pct.unwrap() < 90.0);
        assert_eq!(lipo_mv_to_pct(4200), 100.0);
        assert_eq!(lipo_mv_to_pct(3400), 0.0);
    }

    #[test]
    fn razer_crc_and_name_filter() {
        let mut r = [0u8; RAZER_REPORT_LEN];
        r[6] = 0x02;
        r[7] = 0x07;
        r[8] = 0x80;
        assert_eq!(razer_checksum(&r), 0x02 ^ 0x07 ^ 0x80);

        assert!(is_likely_mouse_name("PRO X SUPERLIGHT 2"));
        assert!(is_likely_mouse_name("Razer Viper V3 Pro"));
        assert!(is_likely_mouse_name("MX Master 3S"));
        assert!(is_likely_mouse_name("WLMouse Beast X"));
        assert!(!is_likely_mouse_name("Keychron K2 Keyboard"));
        assert!(!is_likely_mouse_name("Xbox Wireless Controller"));
        assert!(!is_likely_mouse_name("Sony WH-1000XM5 Headphones"));

        let s: Vec<u16> = "VID_046D&PID_C547".encode_utf16().collect();
        assert!(contains_ascii_ci(&s, b"vid_046d"));
    }
}
