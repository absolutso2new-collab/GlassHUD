use std::sync::OnceLock;
use windows::Win32::Graphics::Gdi::{EnumDisplayDevicesW, DISPLAY_DEVICEW};

use crate::config::Rgba;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Vendor {
    Amd,
    Nvidia,
    Intel,
    Other,
}

pub fn name(v: Vendor) -> &'static str {
    match v {
        Vendor::Amd => "AMD",
        Vendor::Nvidia => "NVIDIA",
        Vendor::Intel => "Intel",
        Vendor::Other => "Авто",
    }
}

pub struct Palette {
    pub cpu: Rgba,
    pub gpu: Rgba,
}

const fn rgb(v: u32) -> Rgba {
    Rgba {
        r: ((v >> 16) & 0xff) as f32 / 255.0,
        g: ((v >> 8) & 0xff) as f32 / 255.0,
        b: (v & 0xff) as f32 / 255.0,
        a: 1.0,
    }
}

const fn main_color(v: Vendor) -> Rgba {
    match v {
        Vendor::Amd => rgb(0xFF2E3F),
        Vendor::Nvidia => rgb(0x76D11A),
        Vendor::Intel => rgb(0x2FB4FF),
        Vendor::Other => rgb(0xF5F5F7),
    }
}

#[cfg(target_arch = "x86_64")]
pub fn cpu() -> Vendor {
    let r = std::arch::x86_64::__cpuid(0);
    let mut v = [0u8; 12];
    v[..4].copy_from_slice(&r.ebx.to_le_bytes());
    v[4..8].copy_from_slice(&r.edx.to_le_bytes());
    v[8..].copy_from_slice(&r.ecx.to_le_bytes());
    match &v {
        b"GenuineIntel" => Vendor::Intel,
        b"AuthenticAMD" => Vendor::Amd,
        _ => Vendor::Other,
    }
}

#[cfg(not(target_arch = "x86_64"))]
pub fn cpu() -> Vendor {
    Vendor::Other
}

pub fn gpu() -> Vendor {
    static GPU: OnceLock<Vendor> = OnceLock::new();
    *GPU.get_or_init(|| {
        let (mut amd, mut nv, mut intel) = (false, false, false);
        let mut i = 0u32;
        loop {
            let mut d = DISPLAY_DEVICEW { cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32, ..Default::default() };
            if !unsafe { EnumDisplayDevicesW(None, i, &mut d, 0) }.as_bool() {
                break;
            }
            i += 1;
            let end = d.DeviceID.iter().position(|&c| c == 0).unwrap_or(d.DeviceID.len());
            let id = String::from_utf16_lossy(&d.DeviceID[..end]).to_ascii_uppercase();
            if id.contains("VEN_10DE") {
                nv = true;
            } else if id.contains("VEN_1002") || id.contains("VEN_1022") {
                amd = true;
            } else if id.contains("VEN_8086") {
                intel = true;
            }
        }
        if nv {
            Vendor::Nvidia
        } else if amd {
            Vendor::Amd
        } else if intel {
            Vendor::Intel
        } else {
            Vendor::Other
        }
    })
}

pub fn palette() -> &'static Palette {
    static P: OnceLock<Palette> = OnceLock::new();
    P.get_or_init(|| {
        let gpu = main_color(gpu());
        let cpu = main_color(cpu());
        Palette { cpu, gpu }
    })
}
