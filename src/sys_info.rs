use std::path::Path;
use windows::core::{BSTR, PCWSTR, VARIANT};
use windows::Win32::Graphics::Gdi::{GetDC, GetDeviceCaps, ReleaseDC, DESKTOPHORZRES, DESKTOPVERTRES};
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoSetProxyBlanket, CLSCTX_INPROC_SERVER,
    COINIT_MULTITHREADED, EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL, RPC_C_IMP_LEVEL_IMPERSONATE,
};
use windows::Win32::System::Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Wmi::{
    IWbemClassObject, IWbemLocator, IWbemServices, WbemLocator, WBEM_FLAG_FORWARD_ONLY,
    WBEM_FLAG_RETURN_IMMEDIATELY, WBEM_INFINITE,
};
use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN};

#[derive(Debug, Clone, Default)]
pub struct StaticSystemInfo {
    pub os_name: String,
    pub os_arch: String,
    pub cpu_name: String,
    pub baseboard: String,
    pub bios_version: String,
    pub display_info: String,
    pub osd_version: String,
}

#[derive(Debug, Clone, Default)]
pub struct DynamicSysStats {
    pub mem_used_gb: f64,
    pub mem_total_gb: f64,
    pub mem_percent: u32,
    pub disk_free_gb: f64,
    pub disk_total_gb: f64,
    pub disk_percent: u32,
}

pub fn query_dynamic_stats() -> DynamicSysStats {
    let mut stats = DynamicSysStats::default();
    unsafe {
        let mut mem = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        if GlobalMemoryStatusEx(&mut mem).is_ok() {
            let total = mem.ullTotalPhys as f64 / (1024.0 * 1024.0 * 1024.0);
            let avail = mem.ullAvailPhys as f64 / (1024.0 * 1024.0 * 1024.0);
            stats.mem_total_gb = total;
            stats.mem_used_gb = (total - avail).max(0.0);
            stats.mem_percent = mem.dwMemoryLoad;
        }

        let root: Vec<u16> = "C:\\".encode_utf16().chain(std::iter::once(0)).collect();
        let mut free_avail: u64 = 0;
        let mut total_bytes: u64 = 0;
        let mut total_free: u64 = 0;
        if GetDiskFreeSpaceExW(
            PCWSTR(root.as_ptr()),
            Some(&mut free_avail),
            Some(&mut total_bytes),
            Some(&mut total_free),
        )
        .is_ok()
            && total_bytes > 0
        {
            stats.disk_total_gb = total_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
            stats.disk_free_gb = total_free as f64 / (1024.0 * 1024.0 * 1024.0);
            let used = total_bytes.saturating_sub(total_free);
            stats.disk_percent = ((used as f64 / total_bytes as f64) * 100.0).round() as u32;
        }
    }
    stats
}

pub fn query_static_system_info() -> StaticSystemInfo {
    let mut info = StaticSystemInfo {
        os_name: "Windows".into(),
        os_arch: "x64".into(),
        cpu_name: "-".into(),
        baseboard: "-".into(),
        bios_version: "-".into(),
        display_info: query_display_info(),
        osd_version: query_osd_version(),
    };

    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let locator: Result<IWbemLocator, _> =
            CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER);
        let Ok(locator) = locator else { return info };
        let Ok(svc) = locator.ConnectServer(
            &BSTR::from("root\\CIMV2"),
            &BSTR::new(),
            &BSTR::new(),
            &BSTR::new(),
            0,
            &BSTR::new(),
            None,
        ) else {
            return info;
        };
        let _ = CoSetProxyBlanket(
            &svc,
            RPC_C_AUTHN_WINNT,
            RPC_C_AUTHZ_NONE,
            PCWSTR::null(),
            RPC_C_AUTHN_LEVEL_CALL,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            None,
            EOAC_NONE,
        );

        if let Some(os) = wmi_first_row(&svc, "SELECT Caption, OSArchitecture FROM Win32_OperatingSystem") {
            if let Some(c) = get_str(&os, "Caption") {
                info.os_name = c;
            }
            if let Some(a) = get_str(&os, "OSArchitecture") {
                info.os_arch = a;
            }
        }
        if let Some(cpu) = wmi_first_row(&svc, "SELECT Name FROM Win32_Processor") {
            if let Some(n) = get_str(&cpu, "Name") {
                info.cpu_name = n;
            }
        }
        if let Some(bb) = wmi_first_row(&svc, "SELECT Manufacturer, Product FROM Win32_BaseBoard") {
            let m = get_str(&bb, "Manufacturer").unwrap_or_default();
            let p = get_str(&bb, "Product").unwrap_or_default();
            let combined = format!("{m} {p}").trim().to_string();
            if !combined.is_empty() {
                info.baseboard = combined;
            }
        }
        if let Some(bios) = wmi_first_row(&svc, "SELECT SMBIOSBIOSVersion, ReleaseDate FROM Win32_BIOS") {
            let v = get_str(&bios, "SMBIOSBIOSVersion").unwrap_or_default();
            let d = get_str(&bios, "ReleaseDate")
                .map(|s| if s.len() >= 8 { format!("{}-{}-{}", &s[0..4], &s[4..6], &s[6..8]) } else { s })
                .unwrap_or_default();
            info.bios_version = if d.is_empty() { v } else { format!("{v} ({d})") };
        }
    }

    info
}

unsafe fn wmi_first_row(svc: &IWbemServices, query: &str) -> Option<IWbemClassObject> {
    let enumerator = svc
        .ExecQuery(
            &BSTR::from("WQL"),
            &BSTR::from(query),
            WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
            None,
        )
        .ok()?;
    let mut objs: [Option<IWbemClassObject>; 1] = [None];
    let mut returned = 0u32;
    let _ = enumerator.Next(WBEM_INFINITE, &mut objs, &mut returned);
    if returned > 0 {
        objs[0].take()
    } else {
        None
    }
}

unsafe fn get_str(obj: &IWbemClassObject, name: &str) -> Option<String> {
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let mut var = VARIANT::default();
    obj.Get(PCWSTR(wide.as_ptr()), 0, &mut var, None, None).ok()?;
    let s = var.to_string().trim().to_string();
    if s.is_empty() { None } else { Some(s) }
}

fn query_display_info() -> String {
    unsafe {
        let sx = GetSystemMetrics(SM_CXSCREEN);
        let hdc = GetDC(None);
        let w = GetDeviceCaps(hdc, DESKTOPHORZRES);
        let h = GetDeviceCaps(hdc, DESKTOPVERTRES);
        ReleaseDC(None, hdc);
        let scale = if sx > 0 {
            ((w as f64 / sx as f64) * 100.0).round() as i32
        } else {
            100
        };
        format!("{w} × {h} ({scale}%)")
    }
}

fn query_osd_version() -> String {
    let dir = Path::new("C:\\Program Files\\ImagesShow");
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if let Some(rest) = name.strip_prefix("OsdShowV") {
                if let Some(ver) = rest.strip_suffix(".exe") {
                    return format!("V{ver}");
                }
            }
        }
    }
    "未安装".into()
}
