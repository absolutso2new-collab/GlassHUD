use std::cell::RefCell;
use std::ffi::c_void;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::Arc;
use std::time::SystemTime;

use windows::core::{s, w, BOOL, PCWSTR};
use windows::Win32::Devices::HumanInterfaceDevice::HidD_GetHidGuid;
use windows::Win32::Foundation::{
    CloseHandle, COLORREF, HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WAIT_FAILED, WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Storage::FileSystem::{
    FindCloseChangeNotification, FindFirstChangeNotificationW, FindNextChangeNotification,
    FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject, INFINITE};
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetDoubleClickTime, RegisterHotKey, ReleaseCapture, SetCapture, UnregisterHotKey,
    HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::config::{self, Anchor, Config, GlassStyle, Layout, Rgba, ALL_ITEMS};
use crate::sensors::{self, Shared, Snapshot};
use crate::tray::Tray;
use crate::{autostart, fps, util};

const FPS_GREEN: Rgba = Rgba { r: 0.204, g: 0.878, b: 0.42, a: 1.0 };
const FPS_CYAN: Rgba = Rgba { r: 0.184, g: 0.847, b: 1.0, a: 1.0 };

const WM_APP_UPDATE: u32 = WM_APP + 1;
const WM_APP_TRAY: u32 = WM_APP + 2;
const WM_APP_REVEAL: u32 = util::WM_APP_REVEAL;
const WM_APP_SUSPEND_HK: u32 = util::WM_APP_SUSPEND_HK;
const TIMER_SHIFT: usize = 1;
const TIMER_TRAY_CLICK: usize = 2;
const TIMER_SCALE_SAVE: usize = 3;
const HK_TOGGLE: i32 = 1;
const HK_MOVE: i32 = 2;

const CMD_TOGGLE: u32 = 1;
const CMD_MOVE: u32 = 2;
const CMD_SETTINGS: u32 = 3;
const CMD_FOLDER: u32 = 4;
const CMD_AUTOSTART: u32 = 5;
const CMD_ADMIN: u32 = 6;
const CMD_EXIT: u32 = 7;
const CMD_RESET: u32 = 8;
const CMD_GAMES: u32 = 9;
const CMD_CONFIG: u32 = 10;

#[derive(Clone, Copy, Default)]
struct RectF {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

fn rect(l: f32, t: f32, r: f32, b: f32) -> RectF {
    RectF { left: l, top: t, right: r, bottom: b }
}

#[derive(Default, Clone, Copy)]
struct FontMetrics {
    baseline: f32,
    height: f32,
}

struct FontSlot {
    hfont: HFONT,
    metrics: FontMetrics,
}

impl Drop for FontSlot {
    fn drop(&mut self) {
        if !self.hfont.is_invalid() {
            unsafe {
                let _ = DeleteObject(HGDIOBJ(self.hfont.0));
            }
        }
    }
}

struct Formats {
    label: FontSlot,
    value: FontSlot,
    unit: FontSlot,
    hero: FontSlot,
    title: FontSlot,
}

/// Кешированный растеризованный текстовый прогон (8-битная альфа-маска + предвычисленная тень).
struct GlyphRun {
    w: i32,
    h: i32,
    pad: i32,
    advance: f32,
    ink: f32,
    alpha: Vec<u8>,
    shadow: Vec<u8>,
}

struct Surface {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u32,
    w: i32,
    h: i32,
}

impl Surface {
    fn new(w: i32, h: i32) -> Option<Surface> {
        if w <= 0 || h <= 0 {
            return None;
        }
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return None;
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            let Ok(bmp) = CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
                let _ = DeleteDC(dc);
                return None;
            };
            if bits.is_null() {
                let _ = DeleteObject(HGDIOBJ(bmp.0));
                let _ = DeleteDC(dc);
                return None;
            }
            let old = SelectObject(dc, HGDIOBJ(bmp.0));
            Some(Surface { dc, bmp, old, bits: bits as *mut u32, w, h })
        }
    }

    fn pixels_mut(&mut self) -> &mut [u32] {
        unsafe { std::slice::from_raw_parts_mut(self.bits, (self.w as usize) * (self.h as usize)) }
    }

    fn pixels(&self) -> &[u32] {
        unsafe { std::slice::from_raw_parts(self.bits, (self.w as usize) * (self.h as usize)) }
    }

    fn clear(&mut self) {
        self.pixels_mut().fill(0);
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(HGDIOBJ(self.bmp.0));
            let _ = DeleteDC(self.dc);
        }
    }
}

/// Минимальный GDI-растеризатор глифов: рисует белым по чёрному в 32-bit DIB с GRAYSCALE AA и снимает альфу.
struct TextRaster {
    scratch: Option<Surface>,
    utf16_buf: Vec<u16>,
}

impl TextRaster {
    fn new() -> TextRaster {
        TextRaster { scratch: None, utf16_buf: Vec::with_capacity(64) }
    }

    fn release(&mut self) {
        self.scratch = None;
    }

    fn ensure(&mut self, w: i32, h: i32) -> Option<&mut Surface> {
        let need = self.scratch.as_ref().is_none_or(|s| s.w < w || s.h < h);
        if need {
            let nw = (w.max(self.scratch.as_ref().map_or(256, |s| s.w)) as u32).next_power_of_two().min(2048) as i32;
            let nh = (h.max(self.scratch.as_ref().map_or(64, |s| s.h)) as u32).next_power_of_two().min(512) as i32;
            self.scratch = Surface::new(nw, nh);
        }
        self.scratch.as_mut()
    }

    fn measure(&mut self, font: &FontSlot, text: &[u16]) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let Some(sf) = self.ensure(64, 64) else { return 0.0 };
        unsafe {
            let old = SelectObject(sf.dc, HGDIOBJ(font.hfont.0));
            let mut sz = SIZE::default();
            let ok = GetTextExtentPoint32W(sf.dc, text, &mut sz).as_bool();
            SelectObject(sf.dc, old);
            if ok { sz.cx as f32 } else { 0.0 }
        }
    }

    fn rasterize(&mut self, font: &FontSlot, text: &[u16], shadow_d: i32) -> Option<GlyphRun> {
        self.rasterize_into(font, text, shadow_d, None)
    }

    fn rasterize_str(&mut self, font: &FontSlot, s: &str, shadow_d: i32, reuse: Option<GlyphRun>) -> Option<GlyphRun> {
        if s.is_empty() {
            return None;
        }
        let mut buf = std::mem::take(&mut self.utf16_buf);
        buf.clear();
        buf.extend(s.encode_utf16());
        let res = self.rasterize_into(font, &buf, shadow_d, reuse);
        self.utf16_buf = buf;
        res
    }

    fn rasterize_into(&mut self, font: &FontSlot, text: &[u16], shadow_d: i32, reuse: Option<GlyphRun>) -> Option<GlyphRun> {
        if text.is_empty() {
            return None;
        }
        let advance = self.measure(font, text);
        let pad = (shadow_d.max(1) + 2).min(8);
        let rw = (advance.ceil() as i32 + pad * 2 + 2).clamp(1, 2048);
        let rh = (font.metrics.height.ceil() as i32 + pad * 2 + 2).clamp(1, 512);
        let sf = self.ensure(rw, rh)?;
        let sw = sf.w as usize;
        // Очищаем только используемую область scratch-буфера
        let px = sf.pixels_mut();
        for y in 0..rh as usize {
            let row = y * sw;
            px[row..row + rw as usize].fill(0);
        }
        unsafe {
            let old = SelectObject(sf.dc, HGDIOBJ(font.hfont.0));
            SetBkMode(sf.dc, TRANSPARENT);
            SetTextColor(sf.dc, COLORREF(0x00FF_FFFF));
            let _ = ExtTextOutW(sf.dc, pad, pad, ETO_OPTIONS(0), None, PCWSTR(text.as_ptr()), text.len() as u32, None);
            SelectObject(sf.dc, old);
            let _ = GdiFlush();
        }
        let src = sf.pixels();
        let len = (rw as usize) * (rh as usize);
        let (mut alpha, mut shadow) = match reuse {
            Some(r) => (r.alpha, r.shadow),
            None => (Vec::new(), Vec::new()),
        };
        alpha.resize(len, 0);
        let mut min_x = rw;
        for y in 0..rh as usize {
            let srow = y * sw;
            let drow = y * rw as usize;
            for x in 0..rw as usize {
                let a = ((src[srow + x] >> 8) & 0xFF) as u8;
                alpha[drow + x] = a;
                if a > 8 && (x as i32) < min_x {
                    min_x = x as i32;
                }
            }
        }
        let ink = if min_x < rw { (min_x - pad).max(0) as f32 } else { 0.0 };
        if shadow_d > 0 {
            fill_shadow(&alpha, rw, rh, shadow_d, &mut shadow);
        } else {
            shadow.clear();
        }
        Some(GlyphRun { w: rw, h: rh, pad, advance, ink, alpha, shadow })
    }
}

fn fill_shadow(alpha: &[u8], w: i32, h: i32, d: i32, out: &mut Vec<u8>) {
    out.resize(alpha.len(), 0);
    let wu = w as usize;
    for y in 0..h {
        let row = y as usize * wu;
        for x in 0..w {
            let mut m = 0u8;
            for (dx, dy) in [(-d, -d), (d, -d), (-d, d), (d, d)] {
                let sx = x + dx;
                let sy = y + dy;
                if sx >= 0 && sx < w && sy >= 0 && sy < h {
                    m = m.max(alpha[sy as usize * wu + sx as usize]);
                }
            }
            out[row + x as usize] = m;
        }
    }
}

#[inline]
fn to_u8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

#[inline]
fn mouse_dot_metrics(fs: f32) -> (f32, f32) {
    ((fs * 0.24).clamp(2.5, 8.0), (fs * 0.36).max(3.5))
}

fn draw_dot(sf: &mut Surface, cx: f32, cy: f32, r: f32, color: Rgba, draw_shadow: bool, shadow_d: f32) {
    let pad = if draw_shadow { shadow_d.max(1.0) + 1.5 } else { 1.5 };
    let x0 = ((cx - r - pad).floor() as i32).max(0);
    let y0 = ((cy - r - pad).floor() as i32).max(0);
    let x1 = ((cx + r + pad).ceil() as i32).min(sf.w);
    let y1 = ((cy + r + pad).ceil() as i32).min(sf.h);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let sr = r + (shadow_d * 0.65).max(0.8);
    let wu = sf.w as usize;
    let px_buf = sf.pixels_mut();
    let (cr, cg, cb) = (to_u8(color.r), to_u8(color.g), to_u8(color.b));
    for y in y0..y1 {
        let dy = y as f32 + 0.5 - cy;
        let row = y as usize * wu;
        for x in x0..x1 {
            let dx = x as f32 + 0.5 - cx;
            let dist = (dx * dx + dy * dy).sqrt();
            if draw_shadow {
                let scov = (sr + 0.5 - dist).clamp(0.0, 1.0);
                if scov > 0.0 {
                    let sa = to_u8(0.65 * color.a * scov);
                    if sa > 0 {
                        blend_px(&mut px_buf[row + x as usize], 0, 0, 0, sa);
                    }
                }
            }
            let cov = (r + 0.5 - dist).clamp(0.0, 1.0);
            if cov > 0.0 {
                let a = to_u8(color.a * cov);
                if a > 0 {
                    blend_px(&mut px_buf[row + x as usize], cr, cg, cb, a);
                }
            }
        }
    }
}

#[inline]
fn div255(v: u32) -> u32 {
    (v + 1 + (v >> 8)) >> 8
}

/// Porter-Duff SRC_OVER в premultiplied BGRA (быстрая целочисленная математика без делений).
#[inline]
fn blend_px(dst: &mut u32, r: u8, g: u8, b: u8, a: u8) {
    if a == 0 {
        return;
    }
    let sa = a as u32;
    let sr = div255(r as u32 * sa + 127);
    let sg = div255(g as u32 * sa + 127);
    let sb = div255(b as u32 * sa + 127);
    if sa == 255 {
        *dst = (255 << 24) | (sr << 16) | (sg << 8) | sb;
        return;
    }
    let d = *dst;
    let inv = 255 - sa;
    let da = (d >> 24) & 0xFF;
    let dr = (d >> 16) & 0xFF;
    let dg = (d >> 8) & 0xFF;
    let db = d & 0xFF;
    let oa = (sa + div255(da * inv + 127)).min(255);
    let or = (sr + div255(dr * inv + 127)).min(255);
    let og = (sg + div255(dg * inv + 127)).min(255);
    let ob = (sb + div255(db * inv + 127)).min(255);
    *dst = (oa << 24) | (or << 16) | (og << 8) | ob;
}

#[inline]
fn rrect_sdf(px: f32, py: f32, r: RectF, rad: f32) -> f32 {
    let hx = (r.right - r.left) * 0.5;
    let hy = (r.bottom - r.top) * 0.5;
    let cx = r.left + hx;
    let cy = r.top + hy;
    let rr = rad.clamp(0.0, hx.min(hy));
    let qx = (px - cx).abs() - (hx - rr);
    let qy = (py - cy).abs() - (hy - rr);
    let ax = qx.max(0.0);
    let ay = qy.max(0.0);
    (ax * ax + ay * ay).sqrt() + qx.max(qy).min(0.0) - rr
}

fn fill_rrect_fn(sf: &mut Surface, r: RectF, rad: f32, color_at: impl Fn(f32, f32) -> Rgba) {
    let (w, h) = (sf.w, sf.h);
    let x0 = (r.left.floor() as i32 - 1).max(0);
    let y0 = (r.top.floor() as i32 - 1).max(0);
    let x1 = (r.right.ceil() as i32 + 1).min(w);
    let y1 = (r.bottom.ceil() as i32 + 1).min(h);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let rr = rad.clamp(0.0, ((r.right - r.left) * 0.5).min((r.bottom - r.top) * 0.5));
    let (ix0, ix1) = (r.left + 0.5, r.right - 0.5);
    let (iy0, iy1) = (r.top + 0.5, r.bottom - 0.5);
    let (cx0, cx1) = (r.left + rr, r.right - rr);
    let (cy0, cy1) = (r.top + rr, r.bottom - rr);
    let px_buf = sf.pixels_mut();
    let wu = w as usize;
    for y in y0..y1 {
        let fy = y as f32 + 0.5;
        let row = y as usize * wu;
        let in_y = fy >= iy0 && fy <= iy1;
        let in_cy = fy >= cy0 && fy <= cy1;
        for x in x0..x1 {
            let fx = x as f32 + 0.5;
            let cov = if in_y && fx >= ix0 && fx <= ix1 && (in_cy || (fx >= cx0 && fx <= cx1)) {
                1.0
            } else {
                (0.5 - rrect_sdf(fx, fy, r, rad)).clamp(0.0, 1.0)
            };
            if cov > 0.0 {
                let c = color_at(fx, fy);
                let a = to_u8(c.a * cov);
                if a > 0 {
                    blend_px(&mut px_buf[row + x as usize], to_u8(c.r), to_u8(c.g), to_u8(c.b), a);
                }
            }
        }
    }
}

fn stroke_rrect_fn(sf: &mut Surface, r: RectF, rad: f32, bw: f32, dash: f32, color_at: impl Fn(f32, f32) -> Rgba) {
    let (w, h) = (sf.w, sf.h);
    let pad = (bw * 0.5 + 1.5).ceil() as i32;
    let x0 = (r.left.floor() as i32 - pad).max(0);
    let y0 = (r.top.floor() as i32 - pad).max(0);
    let x1 = (r.right.ceil() as i32 + pad).min(w);
    let y1 = (r.bottom.ceil() as i32 + pad).min(h);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let half = bw * 0.5;
    let rr = rad.clamp(0.0, ((r.right - r.left) * 0.5).min((r.bottom - r.top) * 0.5));
    let m = half + 0.5;
    let (ix0, ix1) = (r.left + m, r.right - m);
    let (iy0, iy1) = (r.top + m, r.bottom - m);
    let (cx0, cx1) = (r.left + rr, r.right - rr);
    let (cy0, cy1) = (r.top + rr, r.bottom - rr);
    let px_buf = sf.pixels_mut();
    let wu = w as usize;
    for y in y0..y1 {
        let fy = y as f32 + 0.5;
        let row = y as usize * wu;
        let in_y = fy >= iy0 && fy <= iy1;
        let in_cy = fy >= cy0 && fy <= cy1;
        for x in x0..x1 {
            let fx = x as f32 + 0.5;
            if in_y && fx >= ix0 && fx <= ix1 && (in_cy || (fx >= cx0 && fx <= cx1)) {
                continue;
            }
            let d = rrect_sdf(fx, fy, r, rad).abs();
            let cov = (m - d).clamp(0.0, 1.0);
            if cov > 0.0 {
                if dash > 0.0 {
                    let dx_edge = (fx - r.left).min(r.right - fx).abs();
                    let dy_edge = (fy - r.top).min(r.bottom - fy).abs();
                    let coord = if dy_edge <= dx_edge { fx } else { fy };
                    if ((coord / dash).floor() as i32 & 1) != 0 {
                        continue;
                    }
                }
                let c = color_at(fx, fy);
                let a = to_u8(c.a * cov);
                if a > 0 {
                    blend_px(&mut px_buf[row + x as usize], to_u8(c.r), to_u8(c.g), to_u8(c.b), a);
                }
            }
        }
    }
}

fn draw_line_aa(sf: &mut Surface, x0: f32, y0: f32, x1: f32, y1: f32, bw: f32, c: Rgba) {
    let (w, h) = (sf.w, sf.h);
    let half = bw * 0.5;
    let max_r = half + 0.5;
    let max_r2 = max_r * max_r;
    let pad = half + 1.5;
    let min_x = (x0.min(x1) - pad).floor().max(0.0) as i32;
    let max_x = (x0.max(x1) + pad).ceil().min(w as f32) as i32;
    let min_y = (y0.min(y1) - pad).floor().max(0.0) as i32;
    let max_y = (y0.max(y1) + pad).ceil().min(h as f32) as i32;
    if min_x >= max_x || min_y >= max_y {
        return;
    }
    let dx = x1 - x0;
    let dy = y1 - y0;
    let len2 = dx * dx + dy * dy;
    let (cr, cg, cb) = (to_u8(c.r), to_u8(c.g), to_u8(c.b));
    let px_buf = sf.pixels_mut();
    let wu = w as usize;
    for y in min_y..max_y {
        let fy = y as f32 + 0.5;
        let row = y as usize * wu;
        for x in min_x..max_x {
            let fx = x as f32 + 0.5;
            let t = if len2 > 1e-6 { ((fx - x0) * dx + (fy - y0) * dy) / len2 } else { 0.0 }.clamp(0.0, 1.0);
            let dx_p = fx - (x0 + t * dx);
            let dy_p = fy - (y0 + t * dy);
            let dist2 = dx_p * dx_p + dy_p * dy_p;
            if dist2 < max_r2 {
                let cov = (max_r - dist2.sqrt()).clamp(0.0, 1.0);
                let a = to_u8(c.a * cov);
                if a > 0 {
                    blend_px(&mut px_buf[row + x as usize], cr, cg, cb, a);
                }
            }
        }
    }
}

fn lerp_stops(stops: &[(f32, Rgba)], t: f32) -> Rgba {
    let t = t.clamp(0.0, 1.0);
    for w in stops.windows(2) {
        let (p0, c0) = w[0];
        let (p1, c1) = w[1];
        if t <= p1 {
            let f = if p1 > p0 { ((t - p0) / (p1 - p0)).clamp(0.0, 1.0) } else { 0.0 };
            return Rgba {
                r: c0.r + (c1.r - c0.r) * f,
                g: c0.g + (c1.g - c0.g) * f,
                b: c0.b + (c1.b - c0.b) * f,
                a: c0.a + (c1.a - c0.a) * f,
            };
        }
    }
    stops.last().map_or(Rgba { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }, |s| s.1)
}

fn blit_glyph_run(sf: &mut Surface, run: &GlyphRun, x: f32, y: f32, c: Rgba, draw_shadow: bool) {
    let ox = x.round() as i32 - run.pad;
    let oy = y.round() as i32 - run.pad;
    let (sw, sh) = (sf.w, sf.h);
    let px_buf = sf.pixels_mut();
    let swu = sw as usize;
    let rwu = run.w as usize;

    let y0 = 0.max(-oy);
    let y1 = run.h.min(sh - oy);
    let x0 = 0.max(-ox);
    let x1 = run.w.min(sw - ox);
    if x0 >= x1 || y0 >= y1 {
        return;
    }

    if draw_shadow && !run.shadow.is_empty() {
        let sh_scale = (0.68 * c.a).clamp(0.0, 1.0);
        let sh_mul = (sh_scale * 255.0 + 0.5) as u32;
        for ry in y0..y1 {
            let drow = (oy + ry) as usize * swu;
            let srow = ry as usize * rwu;
            for rx in x0..x1 {
                let sa = run.shadow[srow + rx as usize] as u32;
                if sa > 0 {
                    let a = ((sa * sh_mul + 127) / 255) as u8;
                    if a > 0 {
                        blend_px(&mut px_buf[drow + (ox + rx) as usize], 0, 0, 0, a);
                    }
                }
            }
        }
    }

    let (cr, cg, cb) = (to_u8(c.r), to_u8(c.g), to_u8(c.b));
    let fg_mul = (c.a.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    for ry in y0..y1 {
        let drow = (oy + ry) as usize * swu;
        let srow = ry as usize * rwu;
        for rx in x0..x1 {
            let ga = run.alpha[srow + rx as usize] as u32;
            if ga > 0 {
                let a = ((ga * fg_mul + 127) / 255) as u8;
                if a > 0 {
                    blend_px(&mut px_buf[drow + (ox + rx) as usize], cr, cg, cb, a);
                }
            }
        }
    }
}

fn font_exists(dc: HDC, name: &str) -> bool {
    let mut lf = LOGFONTW { lfCharSet: DEFAULT_CHARSET, ..Default::default() };
    let w = util::wide(name);
    let n = w.len().min(lf.lfFaceName.len());
    lf.lfFaceName[..n].copy_from_slice(&w[..n]);
    unsafe extern "system" fn cb(_: *const LOGFONTW, _: *const TEXTMETRICW, _: u32, lp: LPARAM) -> i32 {
        *(lp.0 as *mut bool) = true;
        0
    }
    let mut found = false;
    unsafe {
        let _ = EnumFontFamiliesExW(dc, &lf, Some(cb), LPARAM(&mut found as *mut bool as isize), 0);
    }
    found
}

fn make_font_slot(dc: HDC, family: &str, px_size: f32, weight: i32) -> Option<FontSlot> {
    let mut lf = LOGFONTW {
        lfHeight: -(px_size.round().max(6.0) as i32),
        lfWeight: weight,
        lfCharSet: DEFAULT_CHARSET,
        lfOutPrecision: OUT_TT_PRECIS,
        lfClipPrecision: CLIP_DEFAULT_PRECIS,
        lfQuality: ANTIALIASED_QUALITY,
        lfPitchAndFamily: DEFAULT_PITCH.0 | FF_DONTCARE.0,
        ..Default::default()
    };
    let w = util::wide(family);
    let n = w.len().min(lf.lfFaceName.len());
    lf.lfFaceName[..n].copy_from_slice(&w[..n]);
    unsafe {
        let hfont = CreateFontIndirectW(&lf);
        if hfont.is_invalid() {
            return None;
        }
        let old = SelectObject(dc, HGDIOBJ(hfont.0));
        let mut tm = TEXTMETRICW::default();
        let ok = GetTextMetricsW(dc, &mut tm).as_bool();
        SelectObject(dc, old);
        let metrics = if ok {
            FontMetrics { baseline: tm.tmAscent as f32, height: tm.tmHeight as f32 }
        } else {
            FontMetrics { baseline: px_size * 0.8, height: px_size * 1.15 }
        };
        Some(FontSlot { hfont, metrics })
    }
}

struct Row {
    key: String,
    label_run: Option<GlyphRun>,
    unit_run: Option<GlyphRun>,
    val_cache: Option<(String, GlyphRun)>,
    cur_text: String,
    cur_color: Rgba,
    sep: bool,
    hero: bool,
    label_x: f32,
    value_l: f32,
    value_r: f32,
    unit_x: f32,
    baseline: f32,
    sep_a: (f32, f32),
    sep_b: (f32, f32),
    ink: f32,
}

fn group_title(labels: &std::collections::HashMap<String, String>, k: &str) -> (&'static str, Vec<u16>) {
    let (row, id, def) = if matches!(k, "fps" | "frametime" | "low1") {
        ("#fps", "group_fps", "FPS")
    } else if k.starts_with("cpu") {
        ("#cpu", "group_cpu", "CPU")
    } else if k == "ram" {
        ("#ram", "group_ram", "RAM")
    } else if k == "mouse_battery" {
        ("#mouse", "group_mouse", "MOUSE")
    } else {
        ("#gpu", "group_gpu", "GPU")
    };
    (row, text_of(labels.get(id).map(|s| s.as_str()).unwrap_or(def)))
}

fn title_round_adj(text: &[u16], size: f32) -> f32 {
    let round = text.first().and_then(|&c| char::from_u32(c as u32)).is_some_and(|c| "CGOQSceoаеосСОЭЄ".contains(c));
    if round { size * 0.05 } else { 0.0 }
}

struct App {
    hwnd: HWND,
    cfg: Config,
    cfg_sig: Option<(SystemTime, u64)>,
    raster: TextRaster,
    fonts: Option<Formats>,
    rows: Vec<Row>,
    graph: Option<RectF>,
    graph_scratch: Vec<f32>,
    graph_pts: Vec<(f32, f32)>,
    groups: Vec<RectF>,
    interactive: bool,
    dragging: bool,
    drag_off: (i32, i32),
    drag_start: (POINT, RECT),
    resize_edges: u8,
    last_key: u64,
    has_rendered: bool,
    last_warning: String,
    shrink_ticks: u8,
    snap_width: bool,
    ticks: u64,
    width: i32,
    height: i32,
    surface: Option<Surface>,
    bg_cache: Vec<u32>,
    bg_dirty: bool,
    graph_tag_buf: String,
    graph_tag_cache: Option<(String, GlyphRun)>,
    scale: f32,
    snap: Snapshot,
    visible: bool,
    shown: bool,
    preview: bool,
    move_mode: bool,
    shift_timer_ms: u32,
    scale_dirty: bool,
    ignore_tray_up: bool,
    resize_base: (f32, f32),
    resize_orig_scale: f32,
    wheel_accum: i32,
    last_dpi: u32,
    hk_suspended: bool,
    shared: Arc<Shared>,
    tray: Tray,
    group_colors: [Rgba; 5],
    accent_color: Rgba,
    graph_color: Rgba,
    autostart: bool,
    taskbar_msg: u32,
    fse_warned: bool,
    cfg_watch: HANDLE,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

fn text_of(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn cfg_signature() -> Option<(SystemTime, u64)> {
    let m = std::fs::metadata(config::path()).ok()?;
    Some((m.modified().ok()?, m.len()))
}

fn parse_hotkey(s: &str) -> Option<(HOT_KEY_MODIFIERS, u32)> {
    let mut mods = MOD_NOREPEAT;
    let mut has_mod = false;
    let mut vk = None;
    let mut is_alnum = false;
    for part in s.split('+').map(|p| p.trim().to_ascii_lowercase()) {
        match part.as_str() {
            "ctrl" | "control" => {
                mods |= MOD_CONTROL;
                has_mod = true;
            }
            "shift" => {
                mods |= MOD_SHIFT;
                has_mod = true;
            }
            "alt" => {
                mods |= MOD_ALT;
                has_mod = true;
            }
            "win" => {
                mods |= MOD_WIN;
                has_mod = true;
            }
            p if p.len() > 1 && p.starts_with('f') && p[1..].parse::<u32>().is_ok() => {
                let n: u32 = p[1..].parse().ok()?;
                if !(1..=24).contains(&n) {
                    return None;
                }
                vk = Some(0x70 + n - 1);
                is_alnum = false;
            }
            p if p.len() == 1 => {
                let c = p.chars().next()?.to_ascii_uppercase();
                if c.is_ascii_alphanumeric() {
                    vk = Some(c as u32);
                    is_alnum = true;
                }
            }
            "insert" | "ins" => {
                vk = Some(0x2D);
                is_alnum = false;
            }
            "delete" | "del" => {
                vk = Some(0x2E);
                is_alnum = false;
            }
            "home" => {
                vk = Some(0x24);
                is_alnum = false;
            }
            "end" => {
                vk = Some(0x23);
                is_alnum = false;
            }
            "pageup" | "pgup" => {
                vk = Some(0x21);
                is_alnum = false;
            }
            "pagedown" | "pgdn" => {
                vk = Some(0x22);
                is_alnum = false;
            }
            "pause" => {
                vk = Some(0x13);
                is_alnum = false;
            }
            "scrolllock" => {
                vk = Some(0x91);
                is_alnum = false;
            }
            _ => return None,
        }
    }
    if is_alnum && !has_mod {
        return None;
    }
    vk.map(|v| (mods, v))
}

#[repr(C)]
struct AccentPolicy {
    state: i32,
    flags: i32,
    color: u32,
    anim: i32,
}

#[repr(C)]
struct CompositionData {
    attrib: i32,
    data: *mut c_void,
    size: usize,
}

type SetWca = unsafe extern "system" fn(HWND, *mut CompositionData) -> BOOL;

fn set_accent(hwnd: HWND, state: i32, tint: u32) {
    unsafe {
        let Ok(user32) = GetModuleHandleW(w!("user32.dll")) else { return };
        let Some(f) = GetProcAddress(user32, s!("SetWindowCompositionAttribute")) else { return };
        let f: SetWca = std::mem::transmute(f);
        let mut policy = AccentPolicy { state, flags: 2, color: tint, anim: 0 };
        let mut data = CompositionData {
            attrib: 19,
            data: &mut policy as *mut _ as *mut c_void,
            size: std::mem::size_of::<AccentPolicy>(),
        };
        let _ = f(hwnd, &mut data);
    }
}

fn fnv1a_bytes(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001B3);
    }
    h
}

struct RowSpec<'a> {
    label_font: Option<&'a FontSlot>,
    unit_font: Option<&'a FontSlot>,
    shadow_d: i32,
    key: String,
    label: Vec<u16>,
    unit: Vec<u16>,
    sep: bool,
    hero: bool,
    label_x: f32,
    value_l: f32,
    value_r: f32,
    unit_x: f32,
    baseline: f32,
    sep_a: (f32, f32),
    sep_b: (f32, f32),
    extra_ink: f32,
}

impl App {
    fn shadow_d(&self) -> i32 {
        if self.cfg.text_shadow {
            self.scale.round().max(1.0) as i32
        } else {
            0
        }
    }

    fn make_formats(&mut self, s: f32) -> Option<Formats> {
        let fs = self.cfg.font_size * s;
        let dc = self.raster.ensure(64, 64)?.dc;
        let family = if font_exists(dc, &self.cfg.font) {
            self.cfg.font.clone()
        } else {
            "Segoe UI".to_string()
        };
        let label = make_font_slot(dc, &family, fs * 0.88, FW_NORMAL.0 as i32)?;
        let value = make_font_slot(dc, &family, fs * 1.05, FW_SEMIBOLD.0 as i32)?;
        let unit = make_font_slot(dc, &family, fs * 0.76, FW_NORMAL.0 as i32)?;
        let hero = make_font_slot(dc, &family, fs * 2.15, FW_BOLD.0 as i32)?;
        let title = make_font_slot(dc, &family, fs * 0.90, FW_BOLD.0 as i32)?;
        Some(Formats { label, value, unit, hero, title })
    }

    fn build_row(raster: &mut TextRaster, spec: RowSpec<'_>) -> Row {
        let label_run = if !spec.label.is_empty() {
            spec.label_font.and_then(|f| raster.rasterize(f, &spec.label, spec.shadow_d))
        } else {
            None
        };
        let unit_run = if !spec.unit.is_empty() {
            spec.unit_font.and_then(|f| raster.rasterize(f, &spec.unit, spec.shadow_d))
        } else {
            None
        };
        let ink = label_run.as_ref().map_or(0.0, |r| r.ink) + spec.extra_ink;
        Row {
            key: spec.key,
            label_run,
            unit_run,
            val_cache: None,
            cur_text: String::new(),
            cur_color: Rgba { r: 1.0, g: 1.0, b: 1.0, a: 1.0 },
            sep: spec.sep,
            hero: spec.hero,
            label_x: spec.label_x,
            value_l: spec.value_l,
            value_r: spec.value_r,
            unit_x: spec.unit_x,
            baseline: spec.baseline,
            sep_a: spec.sep_a,
            sep_b: spec.sep_b,
            ink,
        }
    }

    fn layout(&mut self) {
        let dpi_raw = unsafe { GetDpiForWindow(self.hwnd) }.max(96);
        self.last_dpi = dpi_raw;
        let dpi = dpi_raw as f32 / 96.0;
        let raw_s = self.cfg.scale * dpi;
        let s = raw_s * (self.cfg.font_size / 13.0);
        self.scale = s;
        self.fonts = self.make_formats(raw_s);
        let Some(f) = self.fonts.take() else { return };
        let sh_d = self.shadow_d();
        let fs = self.cfg.font_size * raw_s;
        let pad = self.cfg.padding * s;
        let row_h = fs * 1.48;
        let gap = fs * 0.55;
        let ugap = fs * 0.14;

        let mut keys: Vec<&str> = Vec::new();
        for k in &self.cfg.items {
            if k == "-" && (keys.is_empty() || keys.last() == Some(&"-")) {
                continue;
            }
            keys.push(k);
        }
        while keys.last() == Some(&"-") {
            keys.pop();
        }

        struct Item {
            key: String,
            label: Vec<u16>,
            unit: Vec<u16>,
            lw: f32,
            vw: f32,
            uw: f32,
        }
        let items: Vec<Item> = keys
            .iter()
            .filter_map(|k| {
                if *k == "-" {
                    return Some(Item { key: "-".into(), label: vec![], unit: vec![], lw: 0.0, vw: 0.0, uw: 0.0 });
                }
                let def = ALL_ITEMS.iter().find(|i| i.0 == *k)?;
                let label = text_of(self.cfg.labels.get(*k).map(|s| s.as_str()).unwrap_or(def.1));
                let unit = text_of(def.2);
                let lw = self.raster.measure(&f.label, &label);
                let vw = self.raster.measure(&f.value, &text_of(def.3));
                let uw = if unit.is_empty() { 0.0 } else { self.raster.measure(&f.unit, &unit) };
                Some(Item { key: k.to_string(), label, unit, lw, vw, uw })
            })
            .collect();

        let vbase_off = (row_h - f.value.metrics.height) / 2.0 + f.value.metrics.baseline;
        let mut rows = Vec::new();
        self.groups.clear();
        let graph_on = self.cfg.frametime_graph;
        let (width, height);

        match self.cfg.layout {
            Layout::Vertical => {
                let hero_on = self.cfg.hero_fps;
                let vpad = pad * 0.8;
                let line_h = fs * 1.36;
                let head_h = fs * 1.48;
                let hero_h = fs * 2.25;
                let group_gap = fs * 0.42;
                let tsize = fs * 0.90;
                let mut grouped: Vec<Vec<Item>> = vec![Vec::new()];
                for mut it in items {
                    if it.key == "-" {
                        grouped.push(Vec::new());
                    } else {
                        if !self.cfg.labels.contains_key(&it.key) {
                            let short = match it.key.as_str() {
                                "cpu_load" | "gpu_load" => Some("Load"),
                                "cpu_clock" | "gpu_clock" => Some("Clock"),
                                "cpu_temp" | "gpu_temp" => Some("Temp"),
                                "cpu_power" | "gpu_power" => Some("Power"),
                                "gpu_hotspot" => Some("Hotspot"),
                                "gpu_mem_temp" => Some("Mem"),
                                "gpu_fan" => Some("Fan"),
                                "vram_clock" => Some("VRAM Clk"),
                                "mouse_battery" => Some("Charge"),
                                _ => None,
                            };
                            if let Some(sh) = short {
                                it.label = text_of(sh);
                                it.lw = self.raster.measure(&f.label, &it.label);
                            }
                        }
                        grouped.last_mut().unwrap().push(it);
                    }
                }
                grouped.retain(|g| !g.is_empty());
                let titles: Vec<(&str, Vec<u16>)> = grouped.iter().map(|g| group_title(&self.cfg.labels, &g[0].key)).collect();
                let tw = titles.iter().map(|t| self.raster.measure(&f.title, &t.1)).fold(0.0, f32::max);
                let body = || grouped.iter().flatten().filter(|i| !(hero_on && i.key == "fps"));
                let lw = body().map(|i| i.lw).fold(0.0, f32::max);
                let vw = body().map(|i| i.vw).fold(0.0, f32::max);
                let uw = body().map(|i| i.uw).fold(0.0, f32::max);
                let label_x = pad;
                let right_col_w = vw + if uw > 0.0 { ugap + uw } else { 0.0 };
                let mut w = pad + lw + gap + right_col_w + pad;
                if body().any(|i| i.key == "mouse_battery") {
                    let (dr, dgap) = mouse_dot_metrics(fs);
                    let pct_w = self.raster.measure(&f.unit, &text_of("%"));
                    let need_tail = (pct_w + dgap + dr * 2.0 - uw).max(0.0);
                    w = w.max(pad + lw + gap + right_col_w + need_tail + pad);
                }
                w = w.max(label_x + tw + pad);
                let has_hero = hero_on && grouped.iter().flatten().any(|i| i.key == "fps");
                if has_hero {
                    let hero_w = self.raster.measure(&f.hero, &text_of("0000"));
                    w = w.max(label_x + tw + gap + hero_w + pad);
                }
                if graph_on {
                    w = w.max(pad * 2.0 + 140.0 * s);
                }
                let unit_x = if uw > 0.0 { w - pad - uw } else { w - pad };
                let value_r = if uw > 0.0 { unit_x - ugap } else { w - pad };
                let value_l = (value_r - vw).max(label_x + lw + gap);
                let card_pad = (fs * 0.35).min(pad * 0.6);
                let show_cards = self.cfg.card_opacity > 0.0 && self.cfg.glass.style != GlassStyle::Clear;
                let mut y = vpad;
                for (gi, (g, (tkey, title))) in grouped.into_iter().zip(titles).enumerate() {
                    if gi > 0 {
                        y += group_gap;
                    }
                    let gy0 = y - card_pad * 0.35;
                    let hero = hero_on && g.iter().any(|i| i.key == "fps");
                    let extra_ink = title_round_adj(&title, tsize);
                    if hero {
                        let baseline = y + (hero_h - f.hero.metrics.height) / 2.0 + f.hero.metrics.baseline;
                        rows.push(Self::build_row(
                            &mut self.raster,
                            RowSpec {
                                label_font: Some(&f.title),
                                unit_font: None,
                                shadow_d: sh_d,
                                key: "fps".into(),
                                label: title,
                                unit: vec![],
                                sep: false,
                                hero: true,
                                label_x,
                                value_l: label_x + tw + gap,
                                value_r: w - pad,
                                unit_x: 0.0,
                                baseline,
                                sep_a: (0.0, 0.0),
                                sep_b: (0.0, 0.0),
                                extra_ink,
                            },
                        ));
                        y += hero_h;
                    } else {
                        let baseline = y + (head_h - f.title.metrics.height) / 2.0 + f.title.metrics.baseline;
                        rows.push(Self::build_row(
                            &mut self.raster,
                            RowSpec {
                                label_font: Some(&f.title),
                                unit_font: None,
                                shadow_d: sh_d,
                                key: tkey.into(),
                                label: title,
                                unit: vec![],
                                sep: false,
                                hero: false,
                                label_x,
                                value_l: label_x + tw,
                                value_r: label_x + tw,
                                unit_x: 0.0,
                                baseline,
                                sep_a: (0.0, 0.0),
                                sep_b: (0.0, 0.0),
                                extra_ink,
                            },
                        ));
                        y += head_h;
                    }
                    for it in g {
                        if hero && it.key == "fps" {
                            continue;
                        }
                        rows.push(Self::build_row(
                            &mut self.raster,
                            RowSpec {
                                label_font: Some(&f.label),
                                unit_font: Some(&f.unit),
                                shadow_d: sh_d,
                                key: it.key,
                                label: it.label,
                                unit: it.unit,
                                sep: false,
                                hero: false,
                                label_x,
                                value_l,
                                value_r,
                                unit_x,
                                baseline: y + (line_h - f.value.metrics.height) / 2.0 + f.value.metrics.baseline,
                                sep_a: (0.0, 0.0),
                                sep_b: (0.0, 0.0),
                                extra_ink: 0.0,
                            },
                        ));
                        y += line_h;
                    }
                    if show_cards {
                        self.groups.push(rect(
                            (pad - card_pad).max(2.0),
                            gy0.max(2.0),
                            (w - pad + card_pad).min(w - 2.0),
                            y + card_pad * 0.35,
                        ));
                    }
                }
                if graph_on {
                    y += group_gap;
                    self.graph = Some(rect(pad, y, w - pad, y + self.cfg.graph_height * s));
                    y += self.cfg.graph_height * s;
                } else {
                    self.graph = None;
                }
                width = w;
                height = y + vpad;
            }
            Layout::Compact => {
                let row_h = fs * 1.42;
                let vpad = pad * 0.7;
                let vbase = (row_h - f.value.metrics.height) / 2.0 + f.value.metrics.baseline;
                let mut groups: Vec<Vec<Item>> = vec![Vec::new()];
                for it in items {
                    if it.key == "-" {
                        groups.push(Vec::new());
                    } else {
                        groups.last_mut().unwrap().push(it);
                    }
                }
                groups.retain(|g| !g.is_empty());
                let titles: Vec<(&str, Vec<u16>)> = groups.iter().map(|g| group_title(&self.cfg.labels, &g[0].key)).collect();
                let tw = titles.iter().map(|t| self.raster.measure(&f.title, &t.1)).fold(0.0, f32::max);
                let pgap = fs * 0.18;
                let igap = fs * 0.5;
                let ugap = fs * 0.12;
                let mut y = vpad;
                let mut max_x = pad + tw;
                for (g, (tkey, title)) in groups.into_iter().zip(titles) {
                    let baseline = y + vbase;
                    let extra_ink = title_round_adj(&title, fs * 0.90);
                    rows.push(Self::build_row(
                        &mut self.raster,
                        RowSpec {
                            label_font: Some(&f.title),
                            unit_font: None,
                            shadow_d: sh_d,
                            key: tkey.into(),
                            label: title,
                            unit: vec![],
                            sep: false,
                            hero: false,
                            label_x: pad,
                            value_l: pad + tw,
                            value_r: pad + tw,
                            unit_x: 0.0,
                            baseline,
                            sep_a: (0.0, 0.0),
                            sep_b: (0.0, 0.0),
                            extra_ink,
                        },
                    ));
                    let mut x = pad + tw + fs * 0.6;
                    for it in g {
                        let prefix = match it.key.as_str() {
                            "low1" => "1%",
                            "gpu_hotspot" => "HS",
                            "gpu_mem_temp" | "vram_clock" => "MEM",
                            "vram" => "VRAM",
                            _ => "",
                        };
                        let prefix = text_of(self.cfg.labels.get(&it.key).map(|s| s.as_str()).unwrap_or(prefix));
                        let label_x = x;
                        if !prefix.is_empty() {
                            x += self.raster.measure(&f.unit, &prefix) + pgap;
                        }
                        let tpl = match it.key.as_str() {
                            "cpu_load" | "gpu_load" | "cpu_temp" | "gpu_temp" | "gpu_hotspot" | "gpu_mem_temp"
                            | "cpu_power" | "mouse_battery" => "00",
                            "gpu_power" => "000",
                            "vram" => "0.0/0",
                            "frametime" => "0.0",
                            "fps" | "low1" => "000",
                            _ => "",
                        };
                        let vw = if tpl.is_empty() { it.vw } else { self.raster.measure(&f.value, &text_of(tpl)) };
                        let value_l = x;
                        x += vw;
                        let value_r = x;
                        let unit_x = x + ugap;
                        if it.uw > 0.0 {
                            x = unit_x + it.uw;
                        }
                        if it.key == "mouse_battery" {
                            let (dr, dgap) = mouse_dot_metrics(fs);
                            x += dgap + dr * 2.0;
                        }
                        rows.push(Self::build_row(
                            &mut self.raster,
                            RowSpec {
                                label_font: Some(&f.unit),
                                unit_font: Some(&f.unit),
                                shadow_d: sh_d,
                                key: it.key,
                                label: prefix,
                                unit: it.unit,
                                sep: false,
                                hero: false,
                                label_x,
                                value_l,
                                value_r,
                                unit_x,
                                baseline,
                                sep_a: (0.0, 0.0),
                                sep_b: (0.0, 0.0),
                                extra_ink: 0.0,
                            },
                        ));
                        max_x = max_x.max(x);
                        x += igap;
                    }
                    y += row_h;
                }
                if graph_on {
                    y += fs * 0.15;
                    let gh = self.cfg.graph_height * s * 0.7;
                    self.graph = Some(rect(pad, y, max_x.max(pad + 140.0 * s), y + gh));
                    max_x = max_x.max(pad + 140.0 * s);
                    y += gh;
                } else {
                    self.graph = None;
                }
                width = max_x + pad;
                height = y + vpad;
            }
            Layout::Horizontal => {
                let vpad = pad * 0.55;
                let mut x = pad;
                let hgap = fs * 0.45;
                let lgap = fs * 0.18;
                let hugap = fs * 0.12;
                let sep_extra = fs * 0.28;
                let mut prev_group: Option<&str> = None;
                for mut it in items {
                    if it.key == "-" {
                        let lx = (x - hgap * 0.5 + sep_extra * 0.5).round() + 0.5;
                        rows.push(Self::build_row(
                            &mut self.raster,
                            RowSpec {
                                label_font: None,
                                unit_font: None,
                                shadow_d: sh_d,
                                key: it.key,
                                label: vec![],
                                unit: vec![],
                                sep: true,
                                hero: false,
                                label_x: 0.0,
                                value_l: 0.0,
                                value_r: 0.0,
                                unit_x: 0.0,
                                baseline: 0.0,
                                sep_a: (lx, vpad + row_h * 0.2),
                                sep_b: (lx, vpad + row_h * 0.8),
                                extra_ink: 0.0,
                            },
                        ));
                        x += sep_extra;
                        prev_group = None;
                        continue;
                    }
                    let grp = group_title(&self.cfg.labels, &it.key).0;
                    if !self.cfg.labels.contains_key(&it.key) {
                        let same_grp = prev_group == Some(grp);
                        let short = match it.key.as_str() {
                            "frametime" => Some(""),
                            "low1" => Some("1%"),
                            "cpu_clock" | "cpu_temp" | "cpu_power" if same_grp => Some(""),
                            "gpu_clock" | "gpu_temp" | "gpu_power" if same_grp => Some(""),
                            "gpu_hotspot" => Some("HS"),
                            "gpu_mem_temp" => Some("MEM"),
                            "gpu_fan" => Some("FAN"),
                            "vram_clock" => Some("VCLK"),
                            "mouse_battery" => Some("MOUSE"),
                            _ => None,
                        };
                        if let Some(sh) = short {
                            it.label = text_of(sh);
                            it.lw = if sh.is_empty() { 0.0 } else { self.raster.measure(&f.label, &it.label) };
                        }
                    }
                    prev_group = Some(grp);
                    let label_x = x;
                    if it.lw > 0.0 {
                        x += it.lw + lgap;
                    }
                    let value_l = x;
                    x += it.vw;
                    let value_r = x;
                    let unit_x = x + hugap;
                    if it.uw > 0.0 {
                        x = unit_x + it.uw;
                    }
                    rows.push(Self::build_row(
                        &mut self.raster,
                        RowSpec {
                            label_font: Some(&f.label),
                            unit_font: Some(&f.unit),
                            shadow_d: sh_d,
                            key: it.key,
                            label: it.label,
                            unit: it.unit,
                            sep: false,
                            hero: false,
                            label_x,
                            value_l,
                            value_r,
                            unit_x,
                            baseline: vpad + vbase_off,
                            sep_a: (0.0, 0.0),
                            sep_b: (0.0, 0.0),
                            extra_ink: 0.0,
                        },
                    ));
                    x += hgap;
                }
                if graph_on {
                    let gw = 64.0 * s;
                    self.graph = Some(rect(x, vpad + row_h * 0.12, x + gw, vpad + row_h * 0.88));
                    x += gw + hgap;
                } else {
                    self.graph = None;
                }
                width = (x - hgap + pad).max(pad * 2.0 + 40.0);
                height = vpad * 2.0 + row_h;
            }
        }
        self.fonts = Some(f);
        self.rows = rows;
        self.snap_width = true;
        self.bg_dirty = true;
        self.graph_tag_cache = None;
        self.width = (width.ceil() as i32).clamp(1, 4096);
        self.height = (height.ceil() as i32).clamp(1, 4096);
    }

    fn apply_config(&mut self) {
        self.group_colors = std::array::from_fn(|i| config::resolve_group_color(&self.cfg, i));
        let p = crate::vendor::palette();
        self.accent_color = if self.cfg.vendor_colors { p.gpu } else { self.cfg.colors.accent };
        self.graph_color = if self.cfg.vendor_colors { p.gpu } else { self.cfg.colors.graph };
        self.shared.interval_ms.store(self.cfg.interval_ms, Ordering::Relaxed);
        self.shared.want_graph.store(self.cfg.frametime_graph, Ordering::Relaxed);
        self.shared.only_games.store(self.cfg.only_in_games, Ordering::Relaxed);
        self.shared.games_windowed.store(self.cfg.games_windowed, Ordering::Relaxed);
        self.shared.debug.store(self.cfg.debug, Ordering::Relaxed);
        if let Ok(mut r) = self.shared.rules.lock() {
            r.games = self.cfg.games.clone();
            r.not_games = self.cfg.not_games.clone();
        }
        self.shared.need.store(sensors::need_mask(&self.cfg.items, self.cfg.frametime_graph), Ordering::Relaxed);
        let preview = self.cfg.only_in_games && util::settings_open();
        self.preview = preview;
        self.shared.preview.store(preview, Ordering::Relaxed);
        self.shared.wake();
        self.layout();
        self.ensure_on_screen();
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                self.left_x(),
                self.cfg.y,
                self.width,
                self.height,
                SWP_NOACTIVATE,
            );
            let pref = DWMWCP_DONOTROUND;
            let _ = DwmSetWindowAttribute(
                self.hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &pref as *const _ as *const c_void,
                std::mem::size_of_val(&pref) as u32,
            );
        }
        self.apply_region();
        let tint = Rgba { a: 0.004, ..self.cfg.colors.tint }.abgr();
        match self.cfg.glass.style {
            GlassStyle::Acrylic => set_accent(self.hwnd, 4, tint),
            GlassStyle::Blur => set_accent(self.hwnd, 3, tint),
            GlassStyle::Clear => set_accent(self.hwnd, 0, 0),
        }
        let mut warn = self.cfg.warnings.clone();
        if !self.hk_suspended {
            warn.extend(self.register_hotkeys());
        }
        let warn = warn.join("\n");
        if warn != self.last_warning {
            if !warn.is_empty() {
                self.tray.balloon("GlassHUD: проверь настройки", &warn, true);
            }
            self.last_warning = warn;
        }
        self.has_rendered = false;
        self.bg_dirty = true;
        self.sync_shown();
        self.render();
    }

    fn left_x(&self) -> i32 {
        match self.cfg.anchor {
            Anchor::Left => self.cfg.x,
            Anchor::Right => self.cfg.x - self.width,
        }
    }

    fn ensure_on_screen(&mut self) {
        unsafe {
            let dx = if self.cfg.anchor == Anchor::Right { -8 } else { 8 };
            let p = POINT { x: self.cfg.x + dx, y: self.cfg.y + 8 };
            let mon = MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            if !GetMonitorInfoW(mon, &mut mi).as_bool() {
                return;
            }
            let m = mi.rcMonitor;
            let max_left = (m.right - self.width).max(m.left);
            let left = self.left_x().clamp(m.left, max_left);
            self.cfg.y = self.cfg.y.clamp(m.top, (m.bottom - self.height).max(m.top));
            self.cfg.x = match self.cfg.anchor {
                Anchor::Left => left,
                Anchor::Right => left + self.width,
            };
        }
    }

    fn unregister_hotkeys(&self) {
        unsafe {
            let _ = UnregisterHotKey(Some(self.hwnd), HK_TOGGLE);
            let _ = UnregisterHotKey(Some(self.hwnd), HK_MOVE);
        }
    }

    fn register_hotkeys(&self) -> Vec<String> {
        let mut failed = Vec::new();
        self.unregister_hotkeys();
        unsafe {
            for (id, hk) in [(HK_TOGGLE, &self.cfg.hotkey_toggle), (HK_MOVE, &self.cfg.hotkey_move)] {
                if let Some((m, vk)) = parse_hotkey(hk) {
                    if RegisterHotKey(Some(self.hwnd), id, m, vk).is_err() {
                        failed.push(format!("Сочетание {hk} занято другой программой"));
                    }
                }
            }
        }
        failed
    }

    fn ensure_surface(&mut self) -> bool {
        if let Some(sf) = &self.surface {
            if sf.w == self.width && sf.h == self.height {
                return true;
            }
        }
        self.surface = Surface::new(self.width, self.height);
        self.surface.is_some()
    }

    fn write_value(cfg: &Config, snap: &Snapshot, key: &str, out: &mut String) -> Rgba {
        out.clear();
        let c = &cfg.colors;
        let Some(v) = snap.get(key) else {
            out.push('—');
            return c.label;
        };
        match key {
            "frametime" | "ram" => {
                let _ = write!(out, "{v:.1}");
            }
            "cpu_clock" => {
                let _ = write!(out, "{v:.2}");
            }
            "vram" => match snap.vram_total {
                Some(t) => {
                    let _ = write!(out, "{v:.1}/{t:.0}");
                }
                None => {
                    let _ = write!(out, "{v:.1}");
                }
            },
            _ => {
                let _ = write!(out, "{v:.0}");
            }
        }
        if key == "fps" {
            let [red, yellow, green] = cfg.fps_tiers;
            return if v <= red {
                c.crit
            } else if v <= yellow {
                c.warn
            } else if v <= green {
                FPS_GREEN
            } else {
                FPS_CYAN
            };
        }
        let mut col = c.text;
        if let Some([warn, crit]) = cfg.thresholds.get(key).copied() {
            if warn > crit {
                if v < crit {
                    col = c.crit;
                } else if v < warn {
                    col = c.warn;
                }
            } else if v >= crit {
                col = c.crit;
            } else if v >= warn {
                col = c.warn;
            }
        }
        col
    }

    fn apply_region(&self) {
        unsafe {
            if self.cfg.glass.style == GlassStyle::Clear {
                let _ = SetWindowRgn(self.hwnd, None, true);
                return;
            }
            let max_r = self.width.min(self.height).max(0);
            let r = ((self.cfg.radius * self.scale * 2.0).round() as i32).min(max_r);
            let rgn = if r > 0 {
                CreateRoundRectRgn(0, 0, self.width + 1, self.height + 1, r, r)
            } else {
                CreateRectRgn(0, 0, self.width, self.height)
            };
            if !rgn.is_invalid() && SetWindowRgn(self.hwnd, Some(rgn), false) == 0 {
                let _ = DeleteObject(HGDIOBJ(rgn.0));
            }
        }
    }

    /// Единый проход обновления значений и вычисления хеша состояния (включая текст, цвет и кадры графика).
    fn sync_values_and_key(&mut self) -> u64 {
        let mut hash = 0xCBF2_9CE4_8422_2325u64;
        for i in 0..self.rows.len() {
            let is_val = !self.rows[i].sep && (!self.rows[i].key.starts_with('#') || self.rows[i].hero);
            if !is_val {
                continue;
            }
            let row = &mut self.rows[i];
            let vc = Self::write_value(&self.cfg, &self.snap, &row.key, &mut row.cur_text);
            hash = fnv1a_bytes(hash, row.cur_text.as_bytes());
            hash = fnv1a_bytes(hash, &vc.abgr().to_le_bytes());
            if row.key == "mouse_battery" {
                hash = fnv1a_bytes(hash, &[self.snap.mouse_charging as u8]);
            }
            hash = fnv1a_bytes(hash, b"|");
            row.cur_color = vc;
        }
        if self.graph.is_some() {
            hash = fnv1a_bytes(hash, &(self.snap.frames.len() as u32).to_le_bytes());
            for &f in &self.snap.frames {
                hash = fnv1a_bytes(hash, &f.to_bits().to_le_bytes());
            }
            hash = fnv1a_bytes(hash, &[fps::status() as u8]);
        }
        hash
    }

    fn ensure_value_runs(&mut self) {
        let Some(f) = self.fonts.take() else { return };
        let sh_d = self.shadow_d();
        for r in &mut self.rows {
            if (r.key.starts_with('#') && !r.hero) || r.sep {
                continue;
            }
            if r.val_cache.as_ref().is_none_or(|(prev, _)| prev != &r.cur_text) {
                let font = if r.hero { &f.hero } else { &f.value };
                let (mut key_buf, reuse) = match r.val_cache.take() {
                    Some((s, run)) => (s, Some(run)),
                    None => (String::new(), None),
                };
                key_buf.clear();
                key_buf.push_str(&r.cur_text);
                if let Some(run) = self.raster.rasterize_str(font, &r.cur_text, sh_d, reuse) {
                    r.val_cache = Some((key_buf, run));
                }
            }
        }
        self.fonts = Some(f);
    }

    fn reflow(&mut self) {
        if self.dragging && self.resize_edges != 0 {
            return;
        }
        let s = self.scale;
        let fs = 13.0 * s;
        let pad = self.cfg.padding * s;
        let horizontal = self.cfg.layout == Layout::Horizontal;
        let (pgap, igap, ugap) = if horizontal {
            (fs * 0.18, fs * 0.45, fs * 0.12)
        } else {
            (fs * 0.18, fs * 0.5, fs * 0.12)
        };
        let sep_extra = fs * 0.28;
        let mut x = if horizontal { pad } else { 0.0f32 };
        let mut max_x = 0.0f32;
        for r in &mut self.rows {
            if r.key.starts_with('#') {
                x = r.value_l + fs * 0.6;
                max_x = max_x.max(r.value_l);
                continue;
            }
            if r.sep {
                if horizontal {
                    let lx = (x - igap * 0.5 + sep_extra * 0.5).round() + 0.5;
                    r.sep_a.0 = lx;
                    r.sep_b.0 = lx;
                    x += sep_extra;
                }
                continue;
            }
            r.label_x = x;
            if let Some(lr) = r.label_run.as_ref() {
                x += lr.advance + pgap;
            }
            r.value_l = x;
            let (vw, inset) = r.val_cache.as_ref().map(|(_, run)| (run.advance, run.ink)).unwrap_or((0.0, 0.0));
            r.ink = inset;
            x += (vw - inset).max(0.0);
            r.value_r = x;
            r.unit_x = x + ugap;
            if let Some(ur) = r.unit_run.as_ref() {
                x = r.unit_x + ur.advance;
            }
            if r.key == "mouse_battery" && self.snap.mouse_charging {
                let (dr, dgap) = mouse_dot_metrics(fs);
                x += dgap + dr * 2.0;
            }
            max_x = max_x.max(x);
            x += igap;
        }
        if let Some(g) = self.graph.as_mut() {
            if horizontal {
                let gw = 64.0 * s;
                g.left = x;
                g.right = x + gw;
                max_x = g.right;
            } else {
                g.right = max_x.max(g.left + 140.0 * s);
                max_x = max_x.max(g.right);
            }
        }
        let w = ((max_x + pad).ceil() as i32).clamp(1, 4096);
        if w <= 0 || w == self.width {
            self.shrink_ticks = 0;
            self.snap_width = false;
            return;
        }
        if w < self.width && !self.snap_width && !self.dragging {
            self.shrink_ticks += 1;
            if self.shrink_ticks < 3 {
                return;
            }
        }
        self.shrink_ticks = 0;
        self.snap_width = false;
        self.width = w;
        self.bg_dirty = true;
        unsafe {
            if self.dragging {
                let _ = SetWindowPos(self.hwnd, None, 0, 0, w, self.height, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
            } else {
                let _ = SetWindowPos(self.hwnd, None, self.left_x(), self.cfg.y, w, self.height, SWP_NOZORDER | SWP_NOACTIVATE);
            }
        }
        self.apply_region();
    }

    fn has_static_bg(&self) -> bool {
        let non_clear = self.cfg.glass.style != GlassStyle::Clear;
        (non_clear && self.cfg.colors.tint.a > 0.0)
            || self.cfg.glass.highlight
            || self.cfg.glass.border
            || (non_clear && !self.groups.is_empty())
            || self.graph.is_some()
            || (self.cfg.layout == Layout::Horizontal && self.rows.iter().any(|r| r.sep))
    }

    fn render_static_bg(&self, sf: &mut Surface) {
        let (w, h) = (self.width as f32, self.height as f32);
        let s = self.scale;
        let rad = (self.cfg.radius * s).min(w * 0.5).min(h * 0.5);
        let c = &self.cfg.colors;
        let panel = rect(0.0, 0.0, w, h);
        let non_clear = self.cfg.glass.style != GlassStyle::Clear;

        if non_clear && c.tint.a > 0.0 {
            fill_rrect_fn(sf, panel, rad, |_, _| c.tint);
        }
        if self.cfg.glass.highlight {
            let white = Rgba { r: 1.0, g: 1.0, b: 1.0, a: 1.0 };
            let stops_v = [
                (0.0, white.alpha(0.16)),
                (0.38, white.alpha(0.04)),
                (0.75, white.alpha(0.0)),
                (1.0, white.alpha(0.05)),
            ];
            let inv_h = 1.0 / h.max(1.0);
            fill_rrect_fn(sf, panel, rad, |_, y| lerp_stops(&stops_v, y * inv_h));
            let stops_d = [(0.0, white.alpha(0.07)), (1.0, white.alpha(0.0))];
            let dx = (w * 0.6).max(1.0);
            let dy = (h * 0.5).max(1.0);
            let denom = dx * dx + dy * dy;
            fill_rrect_fn(sf, panel, rad, |x, y| lerp_stops(&stops_d, (x * dx + y * dy) / denom));
        }
        if self.cfg.glass.border {
            let bw = s.max(1.0);
            let inset = bw * 0.5;
            let edge = rect(inset, inset, w - inset, h - inset);
            let stops = [
                (0.0, c.border.alpha(1.0)),
                (0.45, c.border.alpha(0.25)),
                (1.0, c.border.alpha(0.6)),
            ];
            let denom = (w * w + h * h).max(1.0);
            stroke_rrect_fn(sf, edge, (rad - inset).max(0.0), bw, 0.0, |x, y| {
                lerp_stops(&stops, (x * w + y * h) / denom)
            });
            let inner = rect(inset + bw, inset + bw, w - inset - bw, h - inset - bw);
            let dark = Rgba { r: 0.0, g: 0.0, b: 0.0, a: 0.14 };
            stroke_rrect_fn(sf, inner, (rad - inset - bw).max(0.0), bw, 0.0, |_, _| dark);
        }

        let card = Rgba { r: 1.0, g: 1.0, b: 1.0, a: 1.0 };
        for &gr in &self.groups {
            let cr = (self.cfg.radius * s * 0.62).max(2.0);
            fill_rrect_fn(sf, gr, cr, |_, _| card.alpha(self.cfg.card_opacity));
            let stops = [(0.0, card.alpha(0.16)), (1.0, card.alpha(0.03))];
            let gh = (gr.bottom - gr.top).max(1.0);
            stroke_rrect_fn(sf, gr, cr, s.max(1.0) * 0.8, 0.0, |_, y| lerp_stops(&stops, (y - gr.top) / gh));
        }

        if self.cfg.layout == Layout::Horizontal {
            for row in &self.rows {
                if row.sep {
                    draw_line_aa(sf, row.sep_a.0, row.sep_a.1, row.sep_b.0, row.sep_b.1, s.max(1.0), c.label.alpha(0.28));
                }
            }
        }
    }

    fn render(&mut self) {
        if !self.shown {
            return;
        }
        let key = self.sync_values_and_key();
        self.render_with_key(key);
    }

    fn render_with_key(&mut self, key: u64) {
        if !self.shown {
            return;
        }
        self.last_key = key;
        self.ensure_value_runs();
        if self.cfg.layout == Layout::Compact || self.cfg.layout == Layout::Horizontal {
            self.reflow();
        }
        if !self.ensure_surface() {
            return;
        }
        let Some(mut sf) = self.surface.take() else { return };

        let px_len = (self.width as usize) * (self.height as usize);
        if !self.has_static_bg() {
            if !self.bg_cache.is_empty() {
                self.bg_cache.clear();
                self.bg_cache.shrink_to_fit();
            }
            self.bg_dirty = false;
            sf.clear();
        } else if self.bg_dirty || self.bg_cache.len() != px_len {
            sf.clear();
            self.render_static_bg(&mut sf);
            if let Some(g) = self.graph {
                fill_rrect_fn(&mut sf, g, 5.0 * self.scale, |_, _| Rgba { r: 1.0, g: 1.0, b: 1.0, a: 0.055 });
            }
            self.bg_cache.clear();
            self.bg_cache.extend_from_slice(sf.pixels());
            self.bg_dirty = false;
        } else {
            sf.pixels_mut().copy_from_slice(&self.bg_cache);
        }

        let (w, h) = (self.width as f32, self.height as f32);
        let s = self.scale;
        let rad = self.cfg.radius * s;
        let c = self.cfg.colors.clone();
        let draw_sh = self.cfg.text_shadow;

        if let Some(f) = self.fonts.take() {
            let compact = self.cfg.layout == Layout::Compact;
            for row in &self.rows {
                if row.key.starts_with('#') || row.hero {
                    let tc = match row.key.as_str() {
                        "#fps" | "fps" => self.group_colors[0],
                        "#cpu" => self.group_colors[1],
                        "#gpu" => self.group_colors[2],
                        "#ram" => self.group_colors[3],
                        "#mouse" => self.group_colors[4],
                        _ => self.accent_color,
                    };
                    let tx = (row.label_x - row.ink).round();
                    if let Some(lr) = row.label_run.as_ref() {
                        blit_glyph_run(&mut sf, lr, tx, row.baseline - f.title.metrics.baseline, tc, draw_sh);
                    }
                    if !row.hero {
                        continue;
                    }
                }
                if row.sep {
                    continue;
                }
                if !row.hero {
                    if let Some(lr) = row.label_run.as_ref() {
                        let base = if compact { f.unit.metrics.baseline } else { f.label.metrics.baseline };
                        blit_glyph_run(&mut sf, lr, row.label_x, row.baseline - base, c.label, draw_sh);
                    }
                }
                if let Some((_, vr)) = row.val_cache.as_ref() {
                    if row.hero {
                        let vx = (row.value_r - vr.advance).max(row.value_l);
                        blit_glyph_run(&mut sf, vr, vx, row.baseline - f.hero.metrics.baseline, row.cur_color, draw_sh);
                        continue;
                    }
                    if compact {
                        blit_glyph_run(&mut sf, vr, row.value_l - row.ink, row.baseline - f.value.metrics.baseline, row.cur_color, draw_sh);
                    } else {
                        let vx = row.value_r - vr.advance;
                        blit_glyph_run(&mut sf, vr, vx, row.baseline - f.value.metrics.baseline, row.cur_color, draw_sh);
                    }
                }
                if let Some(ur) = row.unit_run.as_ref() {
                    blit_glyph_run(&mut sf, ur, row.unit_x, row.baseline - f.unit.metrics.baseline, c.unit, draw_sh);
                }
                if row.key == "mouse_battery" && self.snap.mouse_charging {
                    let fs = self.cfg.font_size * s;
                    let (dr, dgap) = mouse_dot_metrics(fs);
                    let right_x = if let Some(ur) = row.unit_run.as_ref() {
                        row.unit_x + ur.advance
                    } else if compact {
                        row.value_l - row.ink + row.val_cache.as_ref().map_or(0.0, |(_, vr)| vr.advance)
                    } else {
                        row.value_r
                    };
                    let cx = right_x + dgap + dr;
                    let cy = row.baseline - f.value.metrics.baseline * 0.35;
                    draw_dot(&mut sf, cx, cy, dr, FPS_GREEN, draw_sh, self.shadow_d() as f32);
                }
            }
            if let Some(g) = self.graph {
                let gc = self.graph_color;
                self.draw_graph(&mut sf, g, &f, &c, gc);
            }
            self.fonts = Some(f);
        }

        if self.move_mode {
            let bw = (1.5 * s).max(1.0);
            let e = rect(bw, bw, w - bw, h - bw);
            let mc = self.accent_color;
            stroke_rrect_fn(&mut sf, e, (rad - bw).max(0.0), bw, (5.0 * s).max(3.0), |_, _| mc);
        }

        unsafe {
            let size = SIZE { cx: self.width, cy: self.height };
            let src = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: (self.cfg.opacity.clamp(0.0, 1.0) * 255.0).round() as u8,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let _ = UpdateLayeredWindow(
                self.hwnd,
                None,
                None,
                Some(&size),
                Some(sf.dc),
                Some(&src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
        }
        self.surface = Some(sf);
        self.has_rendered = true;
    }

    fn draw_graph(&mut self, sf: &mut Surface, g: RectF, f: &Formats, c: &config::Colors, graph_col: Rgba) {
        let s = self.scale;
        let sh_d = self.shadow_d();

        let data = &self.snap.frames;
        if data.len() < 2 {
            let narrow = (g.right - g.left) < 110.0 * s;
            let msg = match fps::status() {
                fps::Status::NeedAdmin => if narrow { "админ" } else { "FPS: нужны права админа" },
                fps::Status::Failed => if narrow { "ошибка" } else { "FPS недоступен" },
                _ => if narrow { "—" } else { "нет кадров" },
            };
            if self.graph_tag_cache.as_ref().is_none_or(|(p, _)| p != msg) {
                let (mut key_buf, reuse) = match self.graph_tag_cache.take() {
                    Some((k, r)) => (k, Some(r)),
                    None => (String::new(), None),
                };
                key_buf.clear();
                key_buf.push_str(msg);
                if let Some(run) = self.raster.rasterize_str(&f.unit, msg, sh_d, reuse) {
                    self.graph_tag_cache = Some((key_buf, run));
                }
            }
            if let Some((_, run)) = self.graph_tag_cache.as_ref() {
                let x = g.left + ((g.right - g.left) - run.advance).max(0.0) / 2.0;
                let y = (g.top + g.bottom) / 2.0 - f.unit.metrics.height / 2.0;
                blit_glyph_run(sf, run, x, y, c.unit, self.cfg.text_shadow);
            }
            return;
        }

        self.graph_scratch.clear();
        self.graph_scratch.extend_from_slice(data);
        let mid = self.graph_scratch.len() / 2;
        let (_, med_ref, _) =
            self.graph_scratch.select_nth_unstable_by(mid, |a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let median = *med_ref;
        let top = data.iter().copied().fold(0.0f32, f32::max);
        let maxv = (top * 1.1).min(median * 4.0).max(median * 2.0).max(1.0);

        let inset = 3.0 * s;
        let (l, r, t, b) = (g.left + inset, g.right - inset, g.top + inset, g.bottom - inset);
        let n = data.len();
        let step = (r - l) / (n - 1) as f32;
        let med_y = b - (median / maxv).min(1.0) * (b - t);
        let my = med_y.round() as i32;
        if my >= 0 && my < sf.h {
            let mx0 = l.floor().max(0.0) as i32;
            let mx1 = r.ceil().min(sf.w as f32) as i32;
            let row_off = my as usize * sf.w as usize;
            let px = sf.pixels_mut();
            for x in mx0..mx1 {
                blend_px(&mut px[row_off + x as usize], 255, 255, 255, 33);
            }
        }

        self.graph_pts.clear();
        self.graph_pts.extend(
            data.iter()
                .enumerate()
                .map(|(i, v)| (l + i as f32 * step, b - (v / maxv).min(1.0) * (b - t))),
        );

        // Вертикальная градиентная заливка под графиком (O(width * height), без PathGeometry)
        let x0 = l.floor().max(0.0) as i32;
        let x1 = r.ceil().min(sf.w as f32) as i32;
        let by = b.ceil().min(sf.h as f32) as i32;
        let span_y = (b - t).max(1.0);
        let (gr, gg, gb) = (to_u8(graph_col.r), to_u8(graph_col.g), to_u8(graph_col.b));
        let swu = sf.w as usize;
        let px_buf = sf.pixels_mut();
        for x in x0..x1 {
            let fx = x as f32 + 0.5;
            let fi = ((fx - l) / step.max(1e-4)).clamp(0.0, (n - 1) as f32);
            let i0 = (fi.floor() as usize).min(n - 1);
            let i1 = (i0 + 1).min(n - 1);
            let frac = fi - i0 as f32;
            let yc = self.graph_pts[i0].1 + (self.graph_pts[i1].1 - self.graph_pts[i0].1) * frac;
            let y0 = (yc.floor() as i32).max(t.floor() as i32).max(0);
            for y in y0..by {
                let fy = y as f32 + 0.5;
                let cov = (fy - yc + 0.5).clamp(0.0, 1.0);
                if cov > 0.0 {
                    let grad_t = ((fy - t) / span_y).clamp(0.0, 1.0);
                    let a = to_u8((0.38 + (0.02 - 0.38) * grad_t) * graph_col.a * cov);
                    if a > 0 {
                        blend_px(&mut px_buf[y as usize * swu + x as usize], gr, gg, gb, a);
                    }
                }
            }
        }

        let lw = (1.2 * s).max(1.0);
        for seg in self.graph_pts.windows(2) {
            draw_line_aa(sf, seg[0].0, seg[0].1, seg[1].0, seg[1].1, lw, graph_col);
        }

        self.graph_tag_buf.clear();
        let _ = write!(self.graph_tag_buf, "{top:.1} ms");
        if self.graph_tag_cache.as_ref().is_none_or(|(p, _)| p != &self.graph_tag_buf) {
            let (mut key_buf, reuse) = match self.graph_tag_cache.take() {
                Some((k, r)) => (k, Some(r)),
                None => (String::new(), None),
            };
            key_buf.clear();
            key_buf.push_str(&self.graph_tag_buf);
            if let Some(run) = self.raster.rasterize_str(&f.unit, &self.graph_tag_buf, sh_d, reuse) {
                self.graph_tag_cache = Some((key_buf, run));
            }
        }
        if let Some((_, run)) = self.graph_tag_cache.as_ref() {
            blit_glyph_run(sf, run, g.left + 5.0 * s, g.top + 2.0 * s, c.unit.alpha(0.85), self.cfg.text_shadow);
        }
    }

    fn sync_shift_timer(&mut self) {
        let ms = if !self.shown || self.move_mode || self.dragging {
            0
        } else if self.interactive {
            100
        } else {
            250
        };
        self.set_shift_timer(ms);
    }

    fn set_shift_timer(&mut self, ms: u32) {
        if self.shift_timer_ms == ms {
            return;
        }
        unsafe {
            if ms == 0 {
                let _ = KillTimer(Some(self.hwnd), TIMER_SHIFT);
            } else {
                SetTimer(Some(self.hwnd), TIMER_SHIFT, ms, None);
            }
        }
        self.shift_timer_ms = ms;
    }

    fn sync_shown(&mut self) {
        let want = self.visible
            && (self.move_mode
                || self.preview
                || !self.cfg.only_in_games
                || self.shared.in_game.load(Ordering::Relaxed));
        if want == self.shown {
            return;
        }
        self.shown = want;
        TOPMOST_ACTIVE.store(want, Ordering::Relaxed);
        if want {
            self.has_rendered = false;
            self.render();
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOSENDCHANGING);
            }
            if self.move_mode {
                self.set_interactive(true);
            }
            self.sync_shift_timer();
        } else {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            self.sync_shift_timer();
            self.set_interactive(false);
            self.surface = None;
            self.bg_cache = Vec::new();
            self.bg_dirty = true;
            self.raster.release();
            self.graph_tag_cache = None;
            for r in &mut self.rows {
                r.val_cache = None;
            }
            trim_memory();
        }
    }

    fn set_visible(&mut self, v: bool) {
        self.visible = v;
        self.shared.paused.store(!v, Ordering::Relaxed);
        self.shared.wake();
        self.sync_shown();
    }

    fn set_interactive(&mut self, on: bool) {
        if on == self.interactive {
            return;
        }
        self.interactive = on;
        util::set_boost(on);
        self.sync_shift_timer();
        unsafe {
            let mut ex = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
            if on {
                ex &= !(WS_EX_TRANSPARENT.0 as isize);
            } else {
                ex |= WS_EX_TRANSPARENT.0 as isize;
            }
            SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, ex);
        }
    }

    fn poll_shift(&mut self) {
        if !self.shown {
            return;
        }
        let want = self.move_mode
            || self.dragging
            || unsafe {
                // Сначала проверяем Shift (1 дешёвое чтение), не дёргая GetCursorPos/GetCursorInfo впустую
                GetAsyncKeyState(VK_SHIFT.0 as i32) < 0 && {
                    let mut pt = POINT::default();
                    let left = self.left_x();
                    let top = self.cfg.y;
                    GetCursorPos(&mut pt).is_ok()
                        && pt.x >= left
                        && pt.x < left + self.width
                        && pt.y >= top
                        && pt.y < top + self.height
                        && {
                            let mut ci = CURSORINFO { cbSize: std::mem::size_of::<CURSORINFO>() as u32, ..Default::default() };
                            GetCursorInfo(&mut ci).is_ok() && (ci.flags.0 & CURSOR_SHOWING.0) != 0
                        }
                }
            };
        self.set_interactive(want);
    }

    fn edge_at(&self, p: POINT) -> u8 {
        let mut r = RECT::default();
        unsafe {
            let _ = GetWindowRect(self.hwnd, &mut r);
        }
        let w = (r.right - r.left).max(1);
        let h = (r.bottom - r.top).max(1);
        // Ограничиваем зону ресайза до 22% ширины/высоты, чтобы центр (56%+) всегда оставался доступен для перетаскивания даже в Horizontal.
        let ex = ((10.0 * self.scale.max(1.0)) as i32).min((w * 22 / 100).max(4));
        let ey = ((10.0 * self.scale.max(1.0)) as i32).min((h * 22 / 100).max(4));
        let mut z = 0u8;
        if p.x < r.left + ex {
            z |= 1;
        }
        if p.x >= r.right - ex {
            z |= 2;
        }
        if p.y < r.top + ey {
            z |= 4;
        }
        if p.y >= r.bottom - ey {
            z |= 8;
        }
        z
    }

    fn update_cursor(&self) -> bool {
        if !self.interactive {
            return false;
        }
        let mut p = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut p);
        }
        let z = if self.dragging { self.resize_edges } else { self.edge_at(p) };
        let id = match z {
            1 | 2 => IDC_SIZEWE,
            4 | 8 => IDC_SIZENS,
            5 | 10 => IDC_SIZENWSE,
            6 | 9 => IDC_SIZENESW,
            _ => IDC_SIZEALL,
        };
        unsafe {
            if let Ok(c) = LoadCursorW(None, id) {
                SetCursor(Some(c));
            }
        }
        true
    }

    fn fit_to(&mut self, w: i32, h: i32) {
        let (bw, bh) = self.resize_base;
        if bw <= 0.0 || bh <= 0.0 {
            return;
        }
        let z = self.resize_edges;
        let raw_scale = if z & 3 != 0 && z & 12 == 0 {
            w.max(40) as f32 / bw
        } else if z & 12 != 0 && z & 3 == 0 {
            h.max(20) as f32 / bh
        } else {
            (w.max(40) as f32 / bw).min(h.max(20) as f32 / bh)
        };
        let new_scale = (raw_scale.clamp(0.5, 3.0) * 100.0).round() / 100.0;
        if (new_scale - self.cfg.scale).abs() < 1e-4 {
            return;
        }
        self.cfg.scale = new_scale;
        self.layout();
    }

    fn drag_begin(&mut self) {
        if !self.interactive {
            return;
        }
        let mut p = POINT::default();
        let mut r = RECT::default();
        unsafe {
            let _ = GetCursorPos(&mut p);
            let _ = GetWindowRect(self.hwnd, &mut r);
            SetCapture(self.hwnd);
        }
        self.drag_off = (p.x - r.left, p.y - r.top);
        self.drag_start = (p, r);
        self.resize_edges = self.edge_at(p);
        if self.resize_edges != 0 {
            let cur_s = self.cfg.scale.max(0.1);
            self.resize_base = (self.width.max(1) as f32 / cur_s, self.height.max(1) as f32 / cur_s);
            self.resize_orig_scale = self.cfg.scale;
        }
        self.dragging = true;
        self.sync_shift_timer();
    }

    fn drag_move(&mut self) {
        if !self.dragging {
            return;
        }
        let mut p = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut p);
        }
        if self.resize_edges != 0 {
            let (p0, r0) = self.drag_start;
            let (dx, dy) = (p.x - p0.x, p.y - p0.y);
            let z = self.resize_edges;
            let mut r = r0;
            if z & 1 != 0 {
                r.left += dx;
            }
            if z & 2 != 0 {
                r.right += dx;
            }
            if z & 4 != 0 {
                r.top += dy;
            }
            if z & 8 != 0 {
                r.bottom += dy;
            }
            let tw = if z & 3 != 0 { r.right - r.left } else { i32::MAX / 4 };
            let th = if z & 12 != 0 { r.bottom - r.top } else { i32::MAX / 4 };
            let before = (self.cfg.layout, self.cfg.scale);
            self.fit_to(tw, th);
            if before == (self.cfg.layout, self.cfg.scale) && self.surface.is_some() {
                return;
            }
            let x = if z & 1 != 0 { r0.right - self.width } else { r0.left };
            let y = if z & 4 != 0 { r0.bottom - self.height } else { r0.top };
            unsafe {
                let _ = SetWindowPos(self.hwnd, None, x, y, self.width, self.height, SWP_NOZORDER | SWP_NOACTIVATE);
            }
            self.apply_region();
            self.has_rendered = false;
            self.render();
            return;
        }
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                None,
                p.x - self.drag_off.0,
                p.y - self.drag_off.1,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOREDRAW | SWP_NOSENDCHANGING,
            );
        }
    }

    fn drag_end(&mut self) {
        if !self.dragging {
            return;
        }
        self.dragging = false;
        unsafe {
            let _ = ReleaseCapture();
        }
        if self.resize_edges != 0 {
            self.resize_edges = 0;
            if (self.cfg.scale - self.resize_orig_scale).abs() >= 1e-4 {
                config::set_values(&[("scale", format!("{:.2}", self.cfg.scale))]);
                self.cfg_sig = cfg_signature();
            }
            self.apply_region();
        }
        self.save_position();
        let cur_dpi = unsafe { GetDpiForWindow(self.hwnd) }.max(96);
        if cur_dpi != self.last_dpi {
            self.apply_config();
        }
        self.poll_shift();
        self.sync_shift_timer();
    }

    fn set_move_mode(&mut self, on: bool) {
        if !on && self.dragging {
            self.drag_end();
        }
        self.move_mode = on;
        if on && !self.visible {
            self.visible = true;
            self.shared.paused.store(false, Ordering::Relaxed);
            self.shared.wake();
        }
        let was_shown = self.shown;
        self.sync_shown();
        if on {
            self.set_interactive(true);
        } else {
            self.poll_shift();
        }
        self.sync_shift_timer();
        if was_shown && self.shown {
            self.has_rendered = false;
            self.render();
        }
    }

    fn update(&mut self) {
        if let Ok(s) = self.shared.snapshot.lock() {
            self.snap.copy_from(&s);
        }
        let settings_open = util::settings_open();
        if self.hk_suspended && !settings_open {
            self.hk_suspended = false;
            let _ = self.register_hotkeys();
        }
        let preview = self.cfg.only_in_games && settings_open;
        if preview != self.preview {
            self.preview = preview;
            self.shared.preview.store(preview, Ordering::Relaxed);
            self.shared.wake();
        }
        self.sync_shown();
        if !self.shown {
            return;
        }
        self.check_exclusive();
        let key = self.sync_values_and_key();
        if !self.has_rendered || key != self.last_key {
            self.render_with_key(key);
        }
        self.ticks += 1;
    }

    fn reload(&mut self, force: bool) {
        if !force && !self.cfg_watch.is_invalid() {
            let changed = unsafe { WaitForSingleObject(self.cfg_watch, 0) == WAIT_OBJECT_0 };
            if !changed {
                return;
            }
            unsafe {
                // Выбираем ограниченное число накопившихся событий каталога (запись .tmp + rename)
                for _ in 0..8 {
                    if WaitForSingleObject(self.cfg_watch, 0) != WAIT_OBJECT_0 {
                        break;
                    }
                    if FindNextChangeNotification(self.cfg_watch).is_err() {
                        let _ = FindCloseChangeNotification(self.cfg_watch);
                        self.cfg_watch = HANDLE::default();
                        break;
                    }
                }
            }
        }
        let sig = cfg_signature();
        if !force && sig == self.cfg_sig {
            return;
        }
        self.cfg_sig = sig;
        match config::load() {
            Ok(c) => {
                self.cfg = c;
                self.apply_config();
            }
            Err(e) => {
                self.tray.balloon("Ошибка в config.toml", &e, true);
                if force {
                    self.apply_config();
                }
            }
        }
    }

    fn check_exclusive(&mut self) {
        if self.fse_warned || !self.shared.in_game.load(Ordering::Relaxed) {
            return;
        }
        let exclusive = unsafe { windows::Win32::UI::Shell::SHQueryUserNotificationState() }
            .is_ok_and(|s| s == windows::Win32::UI::Shell::QUNS_RUNNING_D3D_FULL_SCREEN);
        if exclusive {
            self.fse_warned = true;
            self.tray.balloon(
                "Игра в эксклюзивном полноэкранном режиме",
                "Windows не даёт окнам рисовать поверх такой игры. Включи в игре режим «Полноэкранный в окне» (оконный без рамки) — оверлей появится.",
                false,
            );
        }
    }

    fn save_position(&mut self) {
        let mut r = RECT::default();
        let mut right = false;
        unsafe {
            let _ = GetWindowRect(self.hwnd, &mut r);
            let mon = MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            if GetMonitorInfoW(mon, &mut mi).as_bool() {
                right = (r.left + r.right) / 2 > (mi.rcMonitor.left + mi.rcMonitor.right) / 2;
            }
        }
        self.cfg.anchor = if right { Anchor::Right } else { Anchor::Left };
        self.cfg.x = if right { r.right } else { r.left };
        self.cfg.y = r.top;
        self.ensure_on_screen();
        unsafe {
            let _ = SetWindowPos(self.hwnd, None, self.left_x(), self.cfg.y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
        config::set_values(&[
            ("x", self.cfg.x.to_string()),
            ("y", self.cfg.y.to_string()),
            ("anchor", if right { "\"right\"".into() } else { "\"left\"".into() }),
        ]);
        self.cfg_sig = cfg_signature();
    }

    fn flush_scale(&mut self) {
        if self.scale_dirty {
            self.scale_dirty = false;
            config::set_values(&[("scale", format!("{:.2}", self.cfg.scale))]);
            self.cfg_sig = cfg_signature();
        }
    }

    fn set_scale(&mut self, scale: f32) {
        let next = ((scale * 20.0).round() / 20.0).clamp(0.5, 3.0);
        if (next - self.cfg.scale).abs() < 1e-4 {
            return;
        }
        self.cfg.scale = next;
        self.scale_dirty = true;
        unsafe {
            SetTimer(Some(self.hwnd), TIMER_SCALE_SAVE, 300, None);
        }
        self.layout();
        self.ensure_on_screen();
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                None,
                self.left_x(),
                self.cfg.y,
                self.width,
                self.height,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        self.apply_region();
        self.has_rendered = false;
        self.render();
    }

    fn show_menu(&mut self) {
        let elevated = util::is_elevated();
        self.autostart = autostart::is_enabled();
        let toggle = format!("Оверлей включён\t{}", self.cfg.hotkey_toggle);
        let mv = format!("Режим перемещения\t{}", self.cfg.hotkey_move);
        let mut items: Vec<(u32, &str, bool, bool)> = vec![
            (CMD_TOGGLE, &toggle, self.visible, true),
            (CMD_MOVE, &mv, self.move_mode, true),
            (0, "", false, true),
            (CMD_SETTINGS, "Настройки…", false, true),
            (CMD_CONFIG, "Открыть config.toml", false, true),
            (CMD_FOLDER, "Открыть папку настроек", false, true),
            (CMD_RESET, "Сбросить положение", false, true),
            (CMD_GAMES, "Показывать только в играх", self.cfg.only_in_games, true),
            (CMD_AUTOSTART, "Запускать вместе с Windows", self.autostart, true),
        ];
        if !elevated {
            items.push((CMD_ADMIN, "Перезапустить от администратора (для FPS)", false, true));
        }
        items.push((0, "", false, true));
        items.push((CMD_EXIT, "Выход", false, true));
        let cmd = self.tray.menu(&items);
        self.command(cmd);
    }

    fn command(&mut self, cmd: u32) {
        match cmd {
            CMD_TOGGLE => self.set_visible(!self.visible),
            CMD_MOVE => self.set_move_mode(!self.move_mode),
            CMD_SETTINGS => util::launch_self("--settings"),
            CMD_CONFIG => util::shell_open(&config::path().to_string_lossy()),
            CMD_FOLDER => util::shell_open(&config::dir().to_string_lossy()),
            CMD_GAMES => {
                self.cfg.only_in_games = !self.cfg.only_in_games;
                config::set_values(&[("only_in_games", self.cfg.only_in_games.to_string())]);
                self.cfg_sig = cfg_signature();
                self.shared.only_games.store(self.cfg.only_in_games, Ordering::Relaxed);
                self.shared.wake();
                self.sync_shown();
            }
            CMD_RESET => {
                self.cfg.x = 24;
                self.cfg.y = 24;
                self.cfg.anchor = Anchor::Left;
                config::set_values(&[("x", "24".into()), ("y", "24".into()), ("anchor", "\"left\"".into())]);
                self.cfg_sig = cfg_signature();
                self.apply_config();
            }
            CMD_AUTOSTART => {
                if self.autostart {
                    autostart::disable();
                } else if !autostart::enable() {
                    self.tray.balloon("Автозапуск", "Не удалось включить автозапуск", true);
                }
                self.autostart = autostart::is_enabled();
                if self.autostart && !autostart::task_exists() {
                    self.tray.balloon(
                        "Автозапуск включён без прав администратора",
                        "Оверлей будет стартовать с Windows, но FPS показываться не будет.",
                        false,
                    );
                }
            }
            CMD_ADMIN => {
                if util::run_elevated("--restart", false).is_some() {
                    self.quit();
                }
            }
            CMD_EXIT => self.quit(),
            _ => {}
        }
    }

    fn quit(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_SCALE_SAVE);
        }
        self.flush_scale();
        self.tray.remove();
        fps::shutdown();
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

fn trim_memory() {
    unsafe {
        let _ = windows::Win32::System::Threading::SetProcessWorkingSetSize(
            windows::Win32::System::Threading::GetCurrentProcess(),
            usize::MAX,
            usize::MAX,
        );
    }
}

static TOPMOST_TARGET: AtomicIsize = AtomicIsize::new(0);
static TOPMOST_ACTIVE: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn on_foreground(_: HWINEVENTHOOK, _: u32, _: HWND, _: i32, _: i32, _: u32, _: u32) {
    if !TOPMOST_ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    let h = HWND(TOPMOST_TARGET.load(Ordering::Relaxed) as *mut c_void);
    if !h.is_invalid() {
        let _ = SetWindowPos(h, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOSENDCHANGING);
    }
}

fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| a.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(f)))
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_APP_UPDATE => {
            with_app(|a| a.update());
            LRESULT(0)
        }
        WM_APP_REVEAL => {
            with_app(|a| {
                a.set_visible(true);
                if a.shown {
                    a.has_rendered = false;
                    a.render();
                    let _ = SetWindowPos(a.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOSENDCHANGING);
                } else if a.cfg.only_in_games {
                    a.tray.balloon(
                        "GlassHUD уже работает в трее",
                        "Включён режим «Только в играх» — оверлей появится при запуске игры. Правый клик по значку в трее для настроек.",
                        false,
                    );
                }
            });
            LRESULT(0)
        }
        WM_APP_SUSPEND_HK => {
            let suspend = wp.0 != 0;
            with_app(|a| {
                a.hk_suspended = suspend;
                if suspend {
                    a.unregister_hotkeys();
                } else {
                    let errs = a.register_hotkeys();
                    if !errs.is_empty() {
                        a.tray.balloon("Сочетания клавиш", &errs.join("\n"), true);
                    }
                }
            });
            LRESULT(0)
        }
        WM_APP_TRAY => {
            let ev = (lp.0 & 0xffff) as u32;
            if ev == WM_RBUTTONUP || ev == WM_CONTEXTMENU {
                let _ = KillTimer(Some(hwnd), TIMER_TRAY_CLICK);
                with_app(|a| a.show_menu());
            } else if ev == WM_LBUTTONUP {
                let skip = with_app(|a| std::mem::take(&mut a.ignore_tray_up)).unwrap_or(false);
                if !skip {
                    let delay = GetDoubleClickTime().clamp(150, 600);
                    SetTimer(Some(hwnd), TIMER_TRAY_CLICK, delay, None);
                }
            } else if ev == WM_LBUTTONDBLCLK {
                let _ = KillTimer(Some(hwnd), TIMER_TRAY_CLICK);
                with_app(|a| a.ignore_tray_up = true);
                util::launch_self("--settings");
            }
            LRESULT(0)
        }
        WM_HOTKEY => {
            match wp.0 as i32 {
                HK_TOGGLE => with_app(|a| a.set_visible(!a.visible)),
                HK_MOVE => with_app(|a| a.set_move_mode(!a.move_mode)),
                _ => None,
            };
            LRESULT(0)
        }
        WM_NCHITTEST => {
            if with_app(|a| a.interactive).unwrap_or(false) {
                LRESULT(HTCLIENT as isize)
            } else {
                LRESULT(HTTRANSPARENT as isize)
            }
        }
        WM_SETCURSOR => {
            if with_app(|a| a.update_cursor()).unwrap_or(false) {
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_LBUTTONDOWN => {
            with_app(|a| a.drag_begin());
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            with_app(|a| a.drag_move());
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            with_app(|a| a.drag_end());
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            with_app(|a| a.drag_end());
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            with_app(|a| a.show_menu());
            LRESULT(0)
        }
        WM_TIMER => {
            if wp.0 == TIMER_SHIFT {
                with_app(|a| a.poll_shift());
            } else if wp.0 == TIMER_TRAY_CLICK {
                let _ = KillTimer(Some(hwnd), TIMER_TRAY_CLICK);
                with_app(|a| a.set_visible(!a.visible));
            } else if wp.0 == TIMER_SCALE_SAVE {
                let _ = KillTimer(Some(hwnd), TIMER_SCALE_SAVE);
                with_app(|a| a.flush_scale());
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wp.0 >> 16) & 0xffff) as i16 as i32;
            with_app(|a| {
                if a.interactive {
                    a.wheel_accum += delta;
                    let steps = a.wheel_accum / 120;
                    if steps != 0 {
                        a.wheel_accum -= steps * 120;
                        a.set_scale(a.cfg.scale + steps as f32 * 0.05);
                    }
                }
            });
            LRESULT(0)
        }
        WM_NCRBUTTONUP => {
            with_app(|a| a.show_menu());
            LRESULT(0)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_DPICHANGED | WM_DISPLAYCHANGE => {
            with_app(|a| {
                if !a.dragging {
                    a.apply_config();
                }
            });
            LRESULT(0)
        }
        0x031E /* WM_DWMCOMPOSITIONCHANGED */ => {
            with_app(|a| a.apply_config());
            LRESULT(0)
        }
        WM_DEVICECHANGE => {
            if matches!(wp.0, 0x8000 | 0x8004) {
                with_app(|a| {
                    if a.shared.need.load(Ordering::Relaxed) & sensors::NEED_MOUSE_BATTERY != 0 {
                        a.shared.mouse_recheck.store(true, Ordering::Relaxed);
                        a.shared.wake();
                    }
                });
            }
            LRESULT(0)
        }
        WM_ENDSESSION => {
            if wp.0 != 0 {
                with_app(|a| {
                    a.flush_scale();
                    a.tray.remove();
                });
                fps::shutdown();
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            with_app(|a| a.quit());
            LRESULT(0)
        }
        WM_DESTROY => {
            TOPMOST_ACTIVE.store(false, Ordering::Relaxed);
            TOPMOST_TARGET.store(0, Ordering::Relaxed);
            let _ = KillTimer(Some(hwnd), TIMER_SHIFT);
            let _ = KillTimer(Some(hwnd), TIMER_TRAY_CLICK);
            let _ = KillTimer(Some(hwnd), TIMER_SCALE_SAVE);
            with_app(|a| a.flush_scale());
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => {
            let tb = with_app(|a| a.taskbar_msg).unwrap_or(0);
            if tb != 0 && msg == tb {
                with_app(|a| a.tray.add());
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
    }
}

pub fn run(cfg: Config, cfg_error: Option<String>) {
    unsafe {
        let Ok(hinst) = GetModuleHandleW(None) else { return };
        let class = w!("GlassHUD.Overlay");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_SIZEALL).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let Ok(hwnd) = CreateWindowExW(ex, class, w!("GlassHUD"), WS_POPUP, cfg.x, cfg.y, 10, 10, None, None, Some(hinst.into()), None)
        else {
            return;
        };
        let _ = ChangeWindowMessageFilterEx(hwnd, WM_APP_REVEAL, MSGFLT_ALLOW, None);
        let _ = ChangeWindowMessageFilterEx(hwnd, WM_APP_SUSPEND_HK, MSGFLT_ALLOW, None);

        let dev_filter = DEV_BROADCAST_DEVICEINTERFACE_W {
            dbcc_size: std::mem::size_of::<DEV_BROADCAST_DEVICEINTERFACE_W>() as u32,
            dbcc_devicetype: DBT_DEVTYP_DEVICEINTERFACE.0,
            dbcc_classguid: HidD_GetHidGuid(),
            ..Default::default()
        };
        let dev_notify = RegisterDeviceNotificationW(
            HANDLE(hwnd.0),
            &dev_filter as *const _ as *const c_void,
            DEVICE_NOTIFY_WINDOW_HANDLE,
        )
        .ok();

        let wake_event = CreateEventW(None, false, false, None).unwrap_or_default();
        let cfg_dir = util::wide(&config::dir().to_string_lossy());
        let cfg_watch = FindFirstChangeNotificationW(
            PCWSTR(cfg_dir.as_ptr()),
            false,
            FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_FILE_NAME,
        )
        .unwrap_or_default();

        let shared = Arc::new(Shared {
            snapshot: Default::default(),
            interval_ms: cfg.interval_ms.into(),
            paused: false.into(),
            stopping: false.into(),
            hwnd: (hwnd.0 as isize).into(),
            want_graph: cfg.frametime_graph.into(),
            need: sensors::need_mask(&cfg.items, cfg.frametime_graph).into(),
            in_game: false.into(),
            only_games: cfg.only_in_games.into(),
            games_windowed: cfg.games_windowed.into(),
            debug: cfg.debug.into(),
            preview: false.into(),
            rules: Default::default(),
            wake_event: (wake_event.0 as isize).into(),
            mouse_recheck: false.into(),
        });
        let tray = Tray::new(hwnd, WM_APP_TRAY);
        let taskbar_msg = RegisterWindowMessageW(w!("TaskbarCreated"));

        let mut app = App {
            hwnd,
            cfg,
            cfg_sig: cfg_signature(),
            raster: TextRaster::new(),
            fonts: None,
            rows: Vec::new(),
            graph: None,
            graph_scratch: Vec::with_capacity(160),
            graph_pts: Vec::with_capacity(160),
            groups: Vec::new(),
            interactive: false,
            dragging: false,
            drag_off: (0, 0),
            drag_start: (POINT::default(), RECT::default()),
            resize_edges: 0,
            last_key: 0,
            has_rendered: false,
            last_warning: String::new(),
            shrink_ticks: 0,
            snap_width: true,
            ticks: 0,
            width: 0,
            height: 0,
            surface: None,
            bg_cache: Vec::new(),
            bg_dirty: true,
            graph_tag_buf: String::new(),
            graph_tag_cache: None,
            scale: 1.0,
            snap: Snapshot::default(),
            visible: true,
            shown: false,
            preview: false,
            move_mode: false,
            shift_timer_ms: 0,
            scale_dirty: false,
            ignore_tray_up: false,
            resize_base: (0.0, 0.0),
            resize_orig_scale: 1.0,
            wheel_accum: 0,
            last_dpi: 96,
            hk_suspended: false,
            shared: shared.clone(),
            tray,
            group_colors: [Rgba { r: 1.0, g: 1.0, b: 1.0, a: 1.0 }; 5],
            accent_color: Rgba { r: 1.0, g: 1.0, b: 1.0, a: 1.0 },
            graph_color: Rgba { r: 1.0, g: 1.0, b: 1.0, a: 1.0 },
            autostart: false,
            taskbar_msg,
            fse_warned: false,
            cfg_watch,
        };
        app.apply_config();
        if let Some(e) = cfg_error {
            app.tray.balloon("Ошибка в config.toml", &e, true);
        }
        APP.with(|a| *a.borrow_mut() = Some(app));

        let sensors_thread = sensors::spawn(shared.clone(), WM_APP_UPDATE);
        let initial_shown = with_app(|a| a.shown).unwrap_or(false);
        TOPMOST_TARGET.store(hwnd.0 as isize, Ordering::Relaxed);
        TOPMOST_ACTIVE.store(initial_shown, Ordering::Relaxed);
        let hook = SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            None,
            Some(on_foreground),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );

        let mut msg = MSG::default();
        'msg_loop: loop {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    break 'msg_loop;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let watch = with_app(|a| a.cfg_watch).unwrap_or_default();
            if watch.is_invalid() {
                let r = GetMessageW(&mut msg, None, 0, 0);
                if r.0 <= 0 {
                    break;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            } else {
                let handles = [watch];
                let r = MsgWaitForMultipleObjects(Some(&handles), false, INFINITE, QS_ALLINPUT);
                if r == WAIT_OBJECT_0 {
                    with_app(|a| a.reload(false));
                } else if r == WAIT_FAILED {
                    break;
                }
            }
        }
        let _ = KillTimer(Some(hwnd), TIMER_SHIFT);
        let _ = KillTimer(Some(hwnd), TIMER_TRAY_CLICK);
        let _ = KillTimer(Some(hwnd), TIMER_SCALE_SAVE);
        TOPMOST_ACTIVE.store(false, Ordering::Relaxed);
        TOPMOST_TARGET.store(0, Ordering::Relaxed);
        if let Some(dn) = dev_notify {
            let _ = UnregisterDeviceNotification(dn);
        }
        if !hook.is_invalid() {
            let _ = UnhookWinEvent(hook);
        }

        // Корректно останавливаем поток датчиков до закрытия wake_event (все драйверы выполнят Drop)
        shared.stopping.store(true, Ordering::Relaxed);
        shared.wake();
        if let Some(t) = sensors_thread {
            let _ = t.join();
        }
        shared.wake_event.store(0, Ordering::Relaxed);
        if !wake_event.is_invalid() {
            let _ = CloseHandle(wake_event);
        }
        APP.with(|a| {
            if let Some(app) = a.borrow_mut().take() {
                if !app.cfg_watch.is_invalid() {
                    let _ = FindCloseChangeNotification(app.cfg_watch);
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_hotkeys() {
        assert_eq!(parse_hotkey("Ctrl+Shift+F10"), Some((MOD_NOREPEAT | MOD_CONTROL | MOD_SHIFT, 0x79)));
        assert_eq!(parse_hotkey("Alt+W"), Some((MOD_NOREPEAT | MOD_ALT, b'W' as u32)));
        assert_eq!(parse_hotkey("F1"), Some((MOD_NOREPEAT, 0x70)));
        assert!(parse_hotkey("W").is_none());
        assert!(parse_hotkey("Ctrl+F25").is_none());
        assert!(parse_hotkey("").is_none());
    }

    #[test]
    fn rrect_sdf_signs() {
        let r = rect(10.0, 10.0, 110.0, 60.0);
        assert!(rrect_sdf(60.0, 35.0, r, 12.0) < -10.0);
        assert!(rrect_sdf(5.0, 5.0, r, 12.0) > 0.0);
        assert!((rrect_sdf(10.0, 35.0, r, 12.0)).abs() < 1e-4);
    }

    #[test]
    fn fill_rrect_matches_sdf_reference() {
        let mut fast = Surface::new(64, 48).expect("surface");
        let mut ref_sf = Surface::new(64, 48).expect("surface");
        fast.clear();
        ref_sf.clear();
        let r = rect(4.0, 3.0, 59.0, 44.0);
        let rad = 10.0;
        let col = |x: f32, y: f32| Rgba { r: x / 64.0, g: y / 48.0, b: 0.8, a: 0.75 };
        fill_rrect_fn(&mut fast, r, rad, col);

        let (w, h) = (ref_sf.w, ref_sf.h);
        let px = ref_sf.pixels_mut();
        for y in 0..h {
            let fy = y as f32 + 0.5;
            for x in 0..w {
                let fx = x as f32 + 0.5;
                let cov = (0.5 - rrect_sdf(fx, fy, r, rad)).clamp(0.0, 1.0);
                if cov > 0.0 {
                    let c = col(fx, fy);
                    let a = to_u8(c.a * cov);
                    if a > 0 {
                        blend_px(&mut px[y as usize * w as usize + x as usize], to_u8(c.r), to_u8(c.g), to_u8(c.b), a);
                    }
                }
            }
        }
        assert_eq!(fast.pixels(), ref_sf.pixels());
    }

    #[test]
    fn draw_dot_renders_circle() {
        let mut sf = Surface::new(32, 32).expect("surface");
        sf.clear();
        draw_dot(&mut sf, 16.0, 16.0, 4.0, FPS_GREEN, true, 1.0);
        let px = sf.pixels();
        assert_eq!(px[0], 0);
        assert_eq!(px[16 * 32 + 16] >> 24, 255);
    }
}
