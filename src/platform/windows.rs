use super::{Reading, command};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::time::Duration;
use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::System::Threading::GetSystemTimes;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, SW_RESTORE, SetForegroundWindow, ShowWindow};

pub const PLATFORM: &str = "windows";
pub const DEFAULT_MONITOR_W: f64 = 35.0;
pub const DEFAULT_CPU_IDLE_W: f64 = 30.0;
pub const DEFAULT_CPU_MAX_W: f64 = 140.0;
pub const DEFAULT_SYS_W: f64 = 25.0;
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

pub fn data_dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into());
    PathBuf::from(base).join("PowerTracker")
}

pub fn attach_console() {
    unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
}

fn ft(f: FILETIME) -> u64 {
    ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64
}

/// (idle, total) CPU time across all cores.
pub fn cpu_times() -> (u64, u64) {
    let z = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut i, mut k, mut u) = (z, z, z);
    unsafe { GetSystemTimes(&mut i, &mut k, &mut u) };
    (ft(i), ft(k) + ft(u))
}

pub fn user_idle_secs() -> f64 {
    let mut info = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    unsafe {
        if GetLastInputInfo(&mut info) == 0 {
            return 0.0;
        }
        GetTickCount().wrapping_sub(info.dwTime) as f64 / 1000.0
    }
}

pub fn display_timeout_secs() -> f64 {
    let out = command("powercfg").args(["/q", "SCHEME_CURRENT", "SUB_VIDEO", "VIDEOIDLE"]).output();
    let text = out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    text.lines()
        .find(|l| l.contains("AC Power Setting Index"))
        .and_then(|l| l.rsplit("0x").next())
        .and_then(|h| u64::from_str_radix(h.trim(), 16).ok())
        .map(|v| v as f64)
        .unwrap_or(600.0)
}

type PowerFn = unsafe extern "C" fn(*mut c_void, *mut u32) -> i32;
type UtilFn = unsafe extern "C" fn(*mut c_void, *mut [u32; 2]) -> i32;

struct Nvml {
    power: PowerFn,
    util: UtilFn,
    devices: Vec<*mut c_void>,
}

impl Nvml {
    fn load() -> Option<Self> {
        unsafe {
            let mut lib = LoadLibraryW(wide("nvml.dll").as_ptr());
            if lib.is_null() {
                lib = LoadLibraryW(wide(r"C:\Program Files\NVIDIA Corporation\NVSMI\nvml.dll").as_ptr());
            }
            if lib.is_null() {
                return None;
            }
            let sym = |n: &[u8]| GetProcAddress(lib, n.as_ptr());
            let init: unsafe extern "C" fn() -> i32 = std::mem::transmute(sym(b"nvmlInit_v2\0")?);
            let count: unsafe extern "C" fn(*mut u32) -> i32 = std::mem::transmute(sym(b"nvmlDeviceGetCount_v2\0")?);
            let handle: unsafe extern "C" fn(u32, *mut *mut c_void) -> i32 =
                std::mem::transmute(sym(b"nvmlDeviceGetHandleByIndex_v2\0")?);
            let power: PowerFn = std::mem::transmute(sym(b"nvmlDeviceGetPowerUsage\0")?);
            let util: UtilFn = std::mem::transmute(sym(b"nvmlDeviceGetUtilizationRates\0")?);
            if init() != 0 {
                return None;
            }
            let mut n = 0u32;
            if count(&mut n) != 0 || n == 0 {
                return None;
            }
            let mut devices = Vec::new();
            for i in 0..n {
                let mut h = std::ptr::null_mut();
                if handle(i, &mut h) == 0 {
                    devices.push(h);
                }
            }
            (!devices.is_empty()).then_some(Nvml { power, util, devices })
        }
    }

    fn read(&self) -> Option<(f64, f64)> {
        let (mut watts, mut util, mut ok) = (0.0, 0.0f64, false);
        for &d in &self.devices {
            let mut mw = 0u32;
            let mut u = [0u32; 2];
            unsafe {
                if (self.power)(d, &mut mw) == 0 {
                    watts += mw as f64 / 1000.0;
                    ok = true;
                }
                if (self.util)(d, &mut u) == 0 {
                    util = util.max(u[0] as f64);
                }
            }
        }
        ok.then_some((watts, util))
    }
}

fn smi_read() -> Option<(f64, f64)> {
    let out = command("nvidia-smi").args(["--query-gpu=power.draw,utilization.gpu", "--format=csv,noheader,nounits"]).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let (mut w, mut u) = (0.0, 0.0f64);
    for line in text.lines() {
        let mut p = line.split(',').map(|x| x.trim().parse::<f64>().ok());
        w += p.next().flatten()?;
        u = u.max(p.next().flatten().unwrap_or(0.0));
    }
    Some((w, u))
}

pub struct Meter {
    nvml: Option<Nvml>,
    has_smi: bool,
}

impl Meter {
    pub fn new() -> Self {
        let nvml = Nvml::load();
        let has_smi = nvml.is_none() && smi_read().is_some();
        Meter { nvml, has_smi }
    }

    pub fn read(&mut self) -> Reading {
        let g = self.nvml.as_ref().and_then(|n| n.read()).or_else(|| if self.has_smi { smi_read() } else { None });
        Reading { cpu_w: None, gpu_w: g.map(|x| x.0), total_w: None, gpu_util: g.map(|x| x.1) }
    }
}

const HW_SCRIPT: &str = r#"
$c = Get-CimInstance Win32_Processor | Select-Object -First 1
$g = @(Get-CimInstance Win32_VideoController | ForEach-Object { $_.Name })
$b = @(Get-CimInstance Win32_Battery -ErrorAction SilentlyContinue).Count -gt 0
$p = @(Get-CimInstance -Namespace root\wmi WmiMonitorBasicDisplayParams -ErrorAction SilentlyContinue)
$t = @(Get-CimInstance -Namespace root\wmi WmiMonitorConnectionParams -ErrorAction SilentlyContinue)
$m = @($p | Where-Object Active | ForEach-Object { $i = $_.InstanceName; $tech = ($t | Where-Object InstanceName -eq $i | Select-Object -First 1).VideoOutputTechnology; [pscustomobject]@{ w = $_.MaxHorizontalImageSize; h = $_.MaxVerticalImageSize; tech = $tech } })
[pscustomobject]@{ cpu = $c.Name.Trim(); cores = $c.NumberOfCores; gpus = $g; battery = $b; monitors = $m } | ConvertTo-Json -Compress -Depth 4
"#;

pub fn detect_hardware() -> super::Hardware {
    let out = command("powershell").args(["-NoProfile", "-NonInteractive", "-Command", HW_SCRIPT]).output();
    let v: serde_json::Value = out.ok().and_then(|o| serde_json::from_slice(&o.stdout).ok()).unwrap_or_default();
    let monitors = v["monitors"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|m| {
                    let (w, h) = (m["w"].as_f64()?, m["h"].as_f64()?);
                    let tech = m["tech"].as_u64().unwrap_or(0);
                    (w > 0.0 && h > 0.0).then(|| super::Monitor {
                        diag_in: (w * w + h * h).sqrt() / 2.54,
                        internal: matches!(tech, 0x8000_0000 | 6 | 11 | 13),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    super::Hardware {
        cpu: v["cpu"].as_str().unwrap_or("").to_string(),
        cores: v["cores"].as_u64().unwrap_or(0) as u32,
        gpus: v["gpus"].as_array().map(|a| a.iter().filter_map(|g| g.as_str().map(String::from)).collect()).unwrap_or_default(),
        laptop: v["battery"].as_bool().unwrap_or(false),
        monitors,
    }
}

pub fn focus_existing_window(title: &str) -> bool {
    unsafe {
        let h = FindWindowW(std::ptr::null(), wide(title).as_ptr());
        if h.is_null() {
            return false;
        }
        ShowWindow(h, SW_RESTORE);
        SetForegroundWindow(h);
        true
    }
}

pub fn autostart_on() -> bool {
    command("reg").args(["query", RUN_KEY, "/v", "PowerTracker"]).output().map(|o| o.status.success()).unwrap_or(false)
}

pub fn set_autostart(on: bool) {
    let exe = std::env::current_exe().unwrap_or_default();
    set_autostart_for(on, &exe);
}

fn set_autostart_for(on: bool, exe: &Path) -> bool {
    let mut c = command("reg");
    if on {
        c.args(["add", RUN_KEY, "/v", "PowerTracker", "/t", "REG_SZ", "/d", &format!("\"{}\" --background", exe.display()), "/f"]);
    } else {
        c.args(["delete", RUN_KEY, "/v", "PowerTracker", "/f"]);
    }
    c.output().map(|o| o.status.success()).unwrap_or(false)
}

pub fn kill_others() {
    let _ = command("taskkill").args(["/F", "/IM", "power-tracker.exe", "/FI", &format!("PID ne {}", std::process::id())]).output();
    std::thread::sleep(Duration::from_millis(800));
}

fn powershell(script: &str) -> bool {
    command("powershell").args(["-NoProfile", "-NonInteractive", "-Command", script]).output().map(|o| o.status.success()).unwrap_or(false)
}

fn shortcut(path_expr: &str, target: &Path, dir: &Path) -> bool {
    powershell(&format!(
        "$s=(New-Object -ComObject WScript.Shell).CreateShortcut({path_expr}); $s.TargetPath='{t}'; $s.WorkingDirectory='{d}'; $s.IconLocation='{t},0'; $s.Description='PC power and electricity bill tracker'; $s.Save()",
        t = target.display(),
        d = dir.display()
    ))
}

fn start_menu(name: &str) -> Option<PathBuf> {
    std::env::var("APPDATA").ok().map(|a| PathBuf::from(a).join(r"Microsoft\Windows\Start Menu\Programs").join(name))
}

const DESKTOP_LNK: &str = "(Join-Path ([Environment]::GetFolderPath('Desktop')) 'Power Tracker.lnk')";

pub fn installed_exe() -> PathBuf {
    data_dir().join("power-tracker.exe")
}

pub fn install() {
    let dir = data_dir();
    let _ = std::fs::create_dir_all(&dir);
    let target = installed_exe();
    let me = std::env::current_exe().expect("exe path");
    kill_others();
    if me != target {
        if let Err(e) = std::fs::copy(&me, &target) {
            return println!("Copy failed: {e}");
        }
    }
    let ok = set_autostart_for(true, &target);
    if let Some(old) = start_menu("Power Tracker.url") {
        let _ = std::fs::remove_file(old);
    }
    let lnk_ok = start_menu("Power Tracker.lnk").is_some_and(|lnk| shortcut(&format!("'{}'", lnk.display()), &target, &dir));
    let desk_ok = shortcut(DESKTOP_LNK, &target, &dir);
    let _ = std::process::Command::new(&target).arg("--background").spawn();
    println!("Installed to {}", target.display());
    println!("Auto-start at login: {}", if ok { "on" } else { "FAILED" });
    println!("Start menu shortcut: {}", if lnk_ok { "Power Tracker" } else { "FAILED" });
    println!("Desktop shortcut: {}", if desk_ok { "Power Tracker" } else { "FAILED" });
}

pub fn uninstall() {
    set_autostart_for(false, Path::new(""));
    kill_others();
    for name in ["Power Tracker.url", "Power Tracker.lnk"] {
        if let Some(p) = start_menu(name) {
            let _ = std::fs::remove_file(p);
        }
    }
    powershell(&format!("Remove-Item -LiteralPath {DESKTOP_LNK} -ErrorAction SilentlyContinue"));
    println!("Auto-start removed and tracker stopped. History kept in {}", data_dir().display());
}

pub fn bundle(_out: &Path) {
    println!("The bundle command is for macOS. On Windows use: power-tracker.exe install");
}
