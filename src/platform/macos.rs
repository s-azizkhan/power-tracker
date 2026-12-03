use super::{ProcSample, Reading, command};
use std::collections::HashMap;
use std::ffi::{CString, c_char, c_void};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const PLATFORM: &str = "macos";
pub const DEFAULT_MONITOR_W: f64 = 0.0;
pub const DEFAULT_CPU_IDLE_W: f64 = 2.0;
pub const DEFAULT_CPU_MAX_W: f64 = 30.0;
pub const DEFAULT_SYS_W: f64 = 8.0;
const AGENT_LABEL: &str = "com.powertracker.agent";
const APP_NAME: &str = "Power Tracker.app";

type CFTypeRef = *const c_void;
type CFStringRef = *const c_void;
type CFDictionaryRef = *const c_void;
type CFMutableDictionaryRef = *mut c_void;
type CFArrayRef = *const c_void;
const UTF8: u32 = 0x0800_0100;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringCreateWithCString(alloc: CFTypeRef, s: *const c_char, enc: u32) -> CFStringRef;
    fn CFStringGetCString(s: CFStringRef, buf: *mut c_char, size: isize, enc: u32) -> u8;
    fn CFDictionaryGetValue(d: CFDictionaryRef, key: *const c_void) -> *const c_void;
    fn CFDictionaryCreateMutableCopy(alloc: CFTypeRef, cap: isize, d: CFDictionaryRef) -> CFMutableDictionaryRef;
    fn CFArrayGetCount(a: CFArrayRef) -> isize;
    fn CFArrayGetValueAtIndex(a: CFArrayRef, i: isize) -> *const c_void;
    fn CFRelease(cf: CFTypeRef);
}

#[link(name = "IOReport", kind = "dylib")]
unsafe extern "C" {
    fn IOReportCopyChannelsInGroup(group: CFStringRef, subgroup: CFStringRef, a: u64, b: u64, c: u64) -> CFDictionaryRef;
    fn IOReportCreateSubscription(
        a: *const c_void,
        chans: CFMutableDictionaryRef,
        out: *mut CFMutableDictionaryRef,
        id: u64,
        b: CFTypeRef,
    ) -> *const c_void;
    fn IOReportCreateSamples(sub: *const c_void, chans: CFMutableDictionaryRef, a: CFTypeRef) -> CFDictionaryRef;
    fn IOReportCreateSamplesDelta(a: CFDictionaryRef, b: CFDictionaryRef, c: CFTypeRef) -> CFDictionaryRef;
    fn IOReportChannelGetChannelName(item: CFDictionaryRef) -> CFStringRef;
    fn IOReportChannelGetUnitLabel(item: CFDictionaryRef) -> CFStringRef;
    fn IOReportSimpleGetIntegerValue(item: CFDictionaryRef, idx: i32) -> i64;
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceMatching(name: *const c_char) -> CFMutableDictionaryRef;
    fn IOServiceGetMatchingServices(main_port: u32, matching: CFDictionaryRef, existing: *mut u32) -> i32;
    fn IOIteratorNext(it: u32) -> u32;
    fn IORegistryEntryGetName(entry: u32, name: *mut c_char) -> i32;
    fn IOServiceOpen(service: u32, owning_task: u32, typ: u32, conn: *mut u32) -> i32;
    fn IOObjectRelease(obj: u32) -> i32;
    fn IOConnectCallStructMethod(
        conn: u32,
        selector: u32,
        input: *const c_void,
        input_size: usize,
        output: *mut c_void,
        output_size: *mut usize,
    ) -> i32;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventSourceSecondsSinceLastEventType(state: i32, event_type: u32) -> f64;
}

unsafe extern "C" {
    static mach_task_self_: u32;
    fn mach_host_self() -> u32;
    fn host_statistics(host: u32, flavor: i32, info: *mut i32, count: *mut u32) -> i32;
    fn mach_timebase_info(info: *mut [u32; 2]) -> i32;
    fn proc_listallpids(buf: *mut c_void, size: i32) -> i32;
    fn proc_pid_rusage(pid: i32, flavor: i32, buf: *mut c_void) -> i32;
    fn proc_pidpath(pid: i32, buf: *mut c_void, size: u32) -> i32;
    fn proc_name(pid: i32, buf: *mut c_void, size: u32) -> i32;
}

fn cfstr(s: &str) -> CFStringRef {
    let c = CString::new(s).unwrap_or_default();
    unsafe { CFStringCreateWithCString(std::ptr::null(), c.as_ptr(), UTF8) }
}

fn from_cfstr(s: CFStringRef) -> String {
    if s.is_null() {
        return String::new();
    }
    let mut buf = [0 as c_char; 256];
    unsafe {
        if CFStringGetCString(s, buf.as_mut_ptr(), buf.len() as isize, UTF8) == 0 {
            return String::new();
        }
        std::ffi::CStr::from_ptr(buf.as_ptr()).to_string_lossy().trim().to_string()
    }
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into()))
}

pub fn data_dir() -> PathBuf {
    home().join("Library/Application Support/PowerTracker")
}

pub fn attach_console() {}

/// (idle, total) CPU ticks across all cores.
pub fn cpu_times() -> (u64, u64) {
    let mut ticks = [0i32; 4];
    let mut count = 4u32;
    unsafe {
        if host_statistics(mach_host_self(), 3, ticks.as_mut_ptr(), &mut count) != 0 {
            return (0, 0);
        }
    }
    let t: Vec<u64> = ticks.iter().map(|&v| v as u32 as u64).collect();
    (t[2], t[0] + t[1] + t[2] + t[3])
}

pub fn user_idle_secs() -> f64 {
    unsafe { CGEventSourceSecondsSinceLastEventType(1, u32::MAX) }
}

pub fn display_timeout_secs() -> f64 {
    let out = command("pmset").arg("-g").output();
    let text = out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    text.lines()
        .find(|l| l.trim_start().starts_with("displaysleep"))
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|v| v.parse::<f64>().ok())
        .map(|m| m * 60.0)
        .unwrap_or(600.0)
}

/// CPU and GPU energy from IOReport "Energy Model" (Apple Silicon, no root needed).
struct IoReport {
    sub: *const c_void,
    chans: CFMutableDictionaryRef,
    prev: Option<(CFDictionaryRef, Instant)>,
}

impl IoReport {
    fn new() -> Option<Self> {
        unsafe {
            let group = cfstr("Energy Model");
            let chan = IOReportCopyChannelsInGroup(group, std::ptr::null(), 0, 0, 0);
            CFRelease(group);
            if chan.is_null() {
                return None;
            }
            let chans = CFDictionaryCreateMutableCopy(std::ptr::null(), 0, chan);
            CFRelease(chan);
            let mut out: CFMutableDictionaryRef = std::ptr::null_mut();
            let sub = IOReportCreateSubscription(std::ptr::null(), chans, &mut out, 0, std::ptr::null());
            if sub.is_null() {
                return None;
            }
            Some(IoReport { sub, chans, prev: None })
        }
    }

    /// Average (cpu_w, gpu_w) since the previous call.
    fn sample(&mut self) -> Option<(f64, f64)> {
        unsafe {
            let now = IOReportCreateSamples(self.sub, self.chans, std::ptr::null());
            if now.is_null() {
                return None;
            }
            let t = Instant::now();
            let Some((prev, prev_t)) = self.prev.replace((now, t)) else { return None };
            let dt = t.duration_since(prev_t).as_secs_f64();
            let delta = IOReportCreateSamplesDelta(prev, now, std::ptr::null());
            CFRelease(prev);
            if delta.is_null() || dt <= 0.0 {
                return None;
            }
            let key = cfstr("IOReportChannels");
            let items = CFDictionaryGetValue(delta, key);
            CFRelease(key);
            let (mut cpu, mut gpu) = (0.0, 0.0);
            if !items.is_null() {
                for i in 0..CFArrayGetCount(items) {
                    let item = CFArrayGetValueAtIndex(items, i);
                    let name = from_cfstr(IOReportChannelGetChannelName(item));
                    let unit = from_cfstr(IOReportChannelGetUnitLabel(item));
                    let scale = match unit.as_str() {
                        "mJ" => 1e-3,
                        "uJ" | "µJ" => 1e-6,
                        "nJ" => 1e-9,
                        _ => continue,
                    };
                    let joules = IOReportSimpleGetIntegerValue(item, 0) as f64 * scale;
                    if name.ends_with("CPU Energy") {
                        cpu += joules;
                    } else if name == "GPU Energy" {
                        gpu += joules;
                    }
                }
            }
            CFRelease(delta);
            Some((cpu / dt, gpu / dt))
        }
    }
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct KeyInfo {
    data_size: u32,
    data_type: u32,
    data_attributes: u8,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct KeyDataVer {
    major: u8,
    minor: u8,
    build: u8,
    reserved: u8,
    release: u16,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct PLimitData {
    version: u16,
    length: u16,
    cpu: u32,
    gpu: u32,
    mem: u32,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct KeyData {
    key: u32,
    vers: KeyDataVer,
    p_limit: PLimitData,
    key_info: KeyInfo,
    result: u8,
    status: u8,
    data8: u8,
    data32: u32,
    bytes: [u8; 32],
}

/// Whole-machine power ("PSTR") from the System Management Controller.
struct Smc {
    conn: u32,
    pstr: Option<KeyInfo>,
}

impl Smc {
    fn new() -> Option<Self> {
        unsafe {
            let mut it = 0u32;
            let name = CString::new("AppleSMC").ok()?;
            if IOServiceGetMatchingServices(0, IOServiceMatching(name.as_ptr()), &mut it) != 0 {
                return None;
            }
            let mut found = None;
            loop {
                let dev = IOIteratorNext(it);
                if dev == 0 {
                    break;
                }
                let mut buf = [0 as c_char; 128];
                IORegistryEntryGetName(dev, buf.as_mut_ptr());
                let n = std::ffi::CStr::from_ptr(buf.as_ptr()).to_string_lossy().into_owned();
                if found.is_none() && n == "AppleSMCKeysEndpoint" {
                    let mut conn = 0u32;
                    if IOServiceOpen(dev, mach_task_self_, 0, &mut conn) == 0 {
                        found = Some(conn);
                    }
                }
                IOObjectRelease(dev);
            }
            IOObjectRelease(it);
            found.map(|conn| Smc { conn, pstr: None })
        }
    }

    fn call(&self, input: &KeyData) -> Option<KeyData> {
        let mut out = KeyData::default();
        let mut size = size_of::<KeyData>();
        let rc = unsafe {
            IOConnectCallStructMethod(
                self.conn,
                2,
                (input as *const KeyData).cast(),
                size_of::<KeyData>(),
                (&mut out as *mut KeyData).cast(),
                &mut size,
            )
        };
        (rc == 0 && out.result == 0).then_some(out)
    }

    fn system_power(&mut self) -> Option<f64> {
        let key = u32::from_be_bytes(*b"PSTR");
        if self.pstr.is_none() {
            let info = self.call(&KeyData { key, data8: 9, ..Default::default() })?.key_info;
            if info.data_type != u32::from_be_bytes(*b"flt ") || info.data_size != 4 {
                return None;
            }
            self.pstr = Some(info);
        }
        let out = self.call(&KeyData { key, key_info: self.pstr?, data8: 5, ..Default::default() })?;
        let w = f32::from_le_bytes([out.bytes[0], out.bytes[1], out.bytes[2], out.bytes[3]]) as f64;
        (w.is_finite() && w > 0.0 && w < 2000.0).then_some(w)
    }
}

pub struct Meter {
    ior: Option<IoReport>,
    smc: Option<Smc>,
}

impl Meter {
    pub fn new() -> Self {
        Meter { ior: IoReport::new(), smc: Smc::new() }
    }

    pub fn read(&mut self) -> Reading {
        let cg = self.ior.as_mut().and_then(|r| r.sample());
        let total = self.smc.as_mut().and_then(|s| s.system_power());
        Reading { cpu_w: cg.map(|c| c.0), gpu_w: cg.map(|c| c.1), total_w: total, gpu_util: None }
    }
}

fn timebase_ns() -> f64 {
    let mut tb = [0u32; 2];
    unsafe { mach_timebase_info(&mut tb) };
    if tb[1] == 0 { 1.0 } else { tb[0] as f64 / tb[1] as f64 }
}

pub struct ProcTracker {
    prev: HashMap<(i32, u64), u64>,
    paths: HashMap<i32, String>,
    ns_per_tick: f64,
    prev_cpu: (u64, u64),
}

impl ProcTracker {
    pub fn new() -> Self {
        ProcTracker { prev: HashMap::new(), paths: HashMap::new(), ns_per_tick: timebase_ns(), prev_cpu: cpu_times() }
    }

    pub fn sample(&mut self) -> ProcSample {
        let mut per_pid = HashMap::new();
        let mut pids = vec![0i32; 8192];
        let n = unsafe { proc_listallpids(pids.as_mut_ptr().cast(), (pids.len() * 4) as i32) };
        let mut next = HashMap::with_capacity(self.prev.len());
        for &pid in pids.iter().take(n.max(0) as usize) {
            if pid <= 0 {
                continue;
            }
            let mut ru = [0u64; 32];
            if unsafe { proc_pid_rusage(pid, 2, ru.as_mut_ptr().cast()) } != 0 {
                continue;
            }
            let ns = ((ru[2] + ru[3]) as f64 * self.ns_per_tick) as u64;
            let key = (pid, ru[10]);
            if let Some(&old) = self.prev.get(&key) {
                let d = ns.saturating_sub(old);
                if d > 0 {
                    per_pid.insert(pid as usize, d);
                }
            } else {
                self.paths.remove(&pid);
            }
            next.insert(key, ns);
        }
        let alive: std::collections::HashSet<i32> = next.keys().map(|k| k.0).collect();
        self.paths.retain(|pid, _| alive.contains(pid));
        self.prev = next;
        let cur = cpu_times();
        let busy_ticks = (cur.1 - cur.0).saturating_sub(self.prev_cpu.1 - self.prev_cpu.0);
        self.prev_cpu = cur;
        ProcSample { per_pid, busy: Some(busy_ticks * 10_000_000), unit_secs: 1e-9 }
    }

    pub fn app_name(&mut self, pid: usize) -> String {
        let pid = pid as i32;
        let path = self
            .paths
            .entry(pid)
            .or_insert_with(|| {
                let mut buf = vec![0u8; 4096];
                let n = unsafe { proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
                if n > 0 {
                    return String::from_utf8_lossy(&buf[..n as usize]).into_owned();
                }
                let n = unsafe { proc_name(pid, buf.as_mut_ptr().cast(), 256) };
                if n > 0 { String::from_utf8_lossy(&buf[..n as usize]).into_owned() } else { "Unknown".into() }
            })
            .clone();
        if let Some(i) = path.find(".app/") {
            return path[..i].rsplit('/').next().unwrap_or(&path).to_string();
        }
        let name = path.rsplit('/').next().unwrap_or(&path).to_string();
        match name.as_str() {
            "kernel_task" | "launchd" | "WindowServer" | "mds" | "mds_stores" | "mdworker_shared" => format!("macOS ({name})"),
            _ => name,
        }
    }
}

/// Per-app GPU usage isn't available on macOS without root.
pub struct GpuProcs;

impl GpuProcs {
    pub fn new() -> Option<Self> {
        None
    }

    pub fn sample(&mut self) -> HashMap<usize, f64> {
        HashMap::new()
    }
}

fn sysctl(name: &str) -> String {
    command("sysctl").args(["-n", name]).output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default()
}

pub fn detect_hardware() -> super::Hardware {
    let cpu = sysctl("machdep.cpu.brand_string");
    let laptop = command("pmset")
        .args(["-g", "batt"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).contains("InternalBattery"))
        .unwrap_or(false);
    super::Hardware {
        gpus: vec![format!("{cpu} GPU")],
        cores: sysctl("hw.physicalcpu").parse().unwrap_or(0),
        cpu,
        laptop,
        monitors: Vec::new(),
    }
}

pub fn focus_existing_window(_title: &str) -> bool {
    false
}

fn agent_path() -> PathBuf {
    home().join("Library/LaunchAgents").join(format!("{AGENT_LABEL}.plist"))
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

pub fn autostart_on() -> bool {
    agent_path().exists()
}

pub fn set_autostart(on: bool) {
    let exe = std::env::current_exe().unwrap_or_default();
    set_autostart_for(on, &exe);
}

fn set_autostart_for(on: bool, exe: &Path) -> bool {
    let path = agent_path();
    if !on {
        return std::fs::remove_file(&path).is_ok() || !path.exists();
    }
    let _ = std::fs::create_dir_all(path.parent().unwrap_or(Path::new(".")));
    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{AGENT_LABEL}</string>
  <key>ProgramArguments</key><array><string>{}</string><string>--background</string></array>
  <key>RunAtLoad</key><true/>
  <key>ProcessType</key><string>Interactive</string>
</dict>
</plist>
"#,
        xml_escape(&exe.display().to_string())
    );
    std::fs::write(&path, plist).is_ok()
}

pub fn kill_others() {
    let me = std::process::id().to_string();
    if let Ok(out) = command("pgrep").args(["-x", "power-tracker"]).output() {
        for pid in String::from_utf8_lossy(&out.stdout).split_whitespace().filter(|p| *p != me) {
            let _ = command("kill").arg(pid).output();
        }
    }
    std::thread::sleep(Duration::from_millis(800));
}

const _: () = assert!(size_of::<KeyData>() == 80);
const ICNS: &[u8] = include_bytes!("../../assets/icon.icns");

/// Writes `Power Tracker.app` into `out_dir` and returns the path to its executable.
pub fn make_bundle(out_dir: &Path) -> std::io::Result<PathBuf> {
    let app = out_dir.join(APP_NAME);
    let macos = app.join("Contents/MacOS");
    let res = app.join("Contents/Resources");
    std::fs::create_dir_all(&macos)?;
    std::fs::create_dir_all(&res)?;
    let exe = macos.join("power-tracker");
    let me = std::env::current_exe()?;
    if me.canonicalize().ok() != exe.canonicalize().ok() {
        std::fs::copy(&me, &exe)?;
    }
    std::fs::write(res.join("icon.icns"), ICNS)?;
    std::fs::write(
        app.join("Contents/Info.plist"),
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Power Tracker</string>
  <key>CFBundleDisplayName</key><string>Power Tracker</string>
  <key>CFBundleIdentifier</key><string>com.powertracker.app</string>
  <key>CFBundleExecutable</key><string>power-tracker</string>
  <key>CFBundleIconFile</key><string>icon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>{}</string>
  <key>CFBundleVersion</key><string>{}</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
"#,
            env!("CARGO_PKG_VERSION"),
            env!("CARGO_PKG_VERSION")
        ),
    )?;
    let _ = command("codesign").args(["--force", "--deep", "--sign", "-"]).arg(&app).output();
    Ok(exe)
}

pub fn bundle(out_dir: &Path) {
    match make_bundle(out_dir) {
        Ok(exe) => println!("Built {}", exe.parent().and_then(|p| p.parent()).and_then(|p| p.parent()).unwrap_or(out_dir).display()),
        Err(e) => println!("Bundle failed: {e}"),
    }
}

pub fn installed_exe() -> PathBuf {
    home().join("Applications").join(APP_NAME).join("Contents/MacOS/power-tracker")
}

pub fn install() {
    let apps = home().join("Applications");
    kill_others();
    let exe = match make_bundle(&apps) {
        Ok(e) => e,
        Err(e) => return println!("Install failed: {e}"),
    };
    let ok = set_autostart_for(true, &exe);
    let _ = std::process::Command::new(&exe).arg("--background").spawn();
    println!("Installed to {}", apps.join(APP_NAME).display());
    println!("Start at login: {}", if ok { "on" } else { "FAILED" });
    println!("Open it from Launchpad, Spotlight or ~/Applications. The menu bar shows live watts.");
}

pub fn uninstall() {
    set_autostart_for(false, Path::new(""));
    kill_others();
    println!("Stopped and removed from login items. History kept in {}", data_dir().display());
    println!("To remove the app too, delete {}", home().join("Applications").join(APP_NAME).display());
}
