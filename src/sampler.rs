use crate::apps::{GpuProcs, ProcTracker};
use crate::store::{self, AppUse, Row, Settings};
use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::os::windows::process::CommandExt;
use std::process::Command;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::System::Threading::GetSystemTimes;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};

pub const SAMPLE_SECS: u64 = 2;
const FLUSH_SECS: u64 = 30;
const HISTORY_LEN: usize = (3600 / SAMPLE_SECS) as usize;
const GAP_SECS: f64 = 20.0;
pub const NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Copy, Default)]
pub struct Sample {
    pub ts: f64,
    pub cpu: f64,
    pub gpu: f64,
    pub sys: f64,
    pub mon: f64,
    pub load: f64,
    pub gpu_raw: f64,
    pub gpu_util: f64,
    pub mon_on: bool,
}

impl Sample {
    pub fn total(&self) -> f64 {
        self.cpu + self.gpu + self.sys + self.mon
    }
}

#[derive(Clone)]
pub struct AppNow {
    pub name: String,
    pub cpu: f64,
    pub gpu: f64,
}

#[derive(Default)]
pub struct LiveState {
    pub history: VecDeque<Sample>,
    pub apps: Vec<AppNow>,
}

pub type Live = Arc<Mutex<LiveState>>;

fn now_secs() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

fn ft(f: FILETIME) -> u64 {
    ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64
}

fn cpu_times() -> (u64, u64) {
    let z = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut i, mut k, mut u) = (z, z, z);
    unsafe { GetSystemTimes(&mut i, &mut k, &mut u) };
    (ft(i), ft(k) + ft(u))
}

fn user_idle_secs() -> f64 {
    let mut info = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    unsafe {
        if GetLastInputInfo(&mut info) == 0 {
            return 0.0;
        }
        GetTickCount().wrapping_sub(info.dwTime) as f64 / 1000.0
    }
}

fn display_timeout_secs() -> f64 {
    let out = Command::new("powercfg")
        .args(["/q", "SCHEME_CURRENT", "SUB_VIDEO", "VIDEOIDLE"])
        .creation_flags(NO_WINDOW)
        .output();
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
            let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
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
    let out = Command::new("nvidia-smi")
        .args(["--query-gpu=power.draw,utilization.gpu", "--format=csv,noheader,nounits"])
        .creation_flags(NO_WINDOW)
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let (mut w, mut u) = (0.0, 0.0f64);
    for line in text.lines() {
        let mut p = line.split(',').map(|x| x.trim().parse::<f64>().ok());
        w += p.next().flatten()?;
        u = u.max(p.next().flatten().unwrap_or(0.0));
    }
    Some((w, u))
}

#[derive(Default)]
struct Acc {
    secs: f64,
    cpu: f64,
    gpu: f64,
    sys: f64,
    mon: f64,
    load: f64,
    gpu_raw: f64,
    n: f64,
}

fn flush(con: &rusqlite::Connection, acc: &mut Acc, start: f64) {
    if acc.n == 0.0 {
        return;
    }
    let _ = store::insert(
        con,
        &Row {
            ts: start as i64,
            secs: acc.secs,
            cpu_wh: acc.cpu,
            gpu_wh: acc.gpu,
            sys_wh: acc.sys,
            mon_wh: acc.mon,
            cpu_load: acc.load / acc.n,
            gpu_w: acc.gpu_raw / acc.n,
            kind: "on",
        },
    );
    *acc = Acc::default();
}

pub fn run(live: Live, settings: Arc<RwLock<Settings>>) {
    let con = match store::open() {
        Ok(c) => c,
        Err(_) => return,
    };
    let start = now_secs();
    if let Some(end) = store::last_end(&con) {
        if start - end > 60.0 {
            store::insert_gap(&con, end, start - end, settings.read().unwrap().get("sleep_w"), "off");
        }
    }
    let nvml = Nvml::load();
    let mut procs = ProcTracker::new();
    let mut gpu_procs = GpuProcs::new();
    procs.sample();
    let mut app_acc: HashMap<String, AppUse> = HashMap::new();
    let mut prev = cpu_times();
    let mut timeout = display_timeout_secs();
    let mut timeout_checked = Instant::now();
    let mut acc = Acc::default();
    let mut acc_start = start;
    let mut last = start;
    let mut last_flush = Instant::now();
    let mut last_backup = Instant::now() - Duration::from_secs(86400);

    loop {
        std::thread::sleep(Duration::from_secs(SAMPLE_SECS));
        let now = now_secs();
        let gap = now - last;
        last = now;
        let s = settings.read().unwrap().clone();

        if gap > GAP_SECS {
            flush(&con, &mut acc, acc_start);
            store::flush_apps(&con, acc_start, &app_acc);
            app_acc.clear();
            store::insert_gap(&con, now - gap, gap, s.get("sleep_w"), "sleep");
            acc_start = now;
            prev = cpu_times();
            procs.sample();
            if let Some(g) = gpu_procs.as_mut() {
                g.sample();
            }
            continue;
        }

        let cur = cpu_times();
        let (di, dt) = (cur.0.saturating_sub(prev.0), cur.1.saturating_sub(prev.1));
        prev = cur;
        let load = if dt > 0 { (1.0 - di as f64 / dt as f64).clamp(0.0, 1.0) * 100.0 } else { 0.0 };
        let (gpu_raw, gpu_util) = nvml.as_ref().and_then(|n| n.read()).or_else(smi_read).unwrap_or((15.0, 0.0));

        if timeout_checked.elapsed() > Duration::from_secs(600) {
            timeout = display_timeout_secs();
            timeout_checked = Instant::now();
        }
        let mon_on = timeout == 0.0 || user_idle_secs() < timeout;
        let eff = s.get("psu_eff").max(0.5);
        let cpu_raw = s.get("cpu_idle_w") + (s.get("cpu_max_w") - s.get("cpu_idle_w")).max(0.0) * load / 100.0;
        let sample = Sample {
            ts: now,
            cpu: cpu_raw / eff,
            gpu: gpu_raw / eff,
            sys: s.get("sys_w") / eff,
            mon: if mon_on { s.get("mon_on_w") } else { s.get("mon_standby_w") },
            load,
            gpu_raw,
            gpu_util,
            mon_on,
        };

        let h = gap / 3600.0;
        acc.secs += gap;
        acc.cpu += sample.cpu * h;
        acc.gpu += sample.gpu * h;
        acc.sys += sample.sys * h;
        acc.mon += sample.mon * h;
        acc.load += load;
        acc.gpu_raw += gpu_raw;
        acc.n += 1.0;

        let cpu_dyn = (cpu_raw - s.get("cpu_idle_w")).max(0.0) / eff;
        let gpu_dyn = (gpu_raw - s.get("gpu_idle_w")).max(0.0) / eff;
        let cpu_use = procs.sample();
        let gpu_use = gpu_procs.as_mut().map(|g| g.sample()).unwrap_or_default();
        let cpu_sum: u64 = cpu_use.values().sum();
        let gpu_sum: f64 = gpu_use.values().sum();
        let mut now_apps: HashMap<String, AppNow> = HashMap::new();
        for (&pid, &t) in &cpu_use {
            let name = procs.app_name(pid);
            let e = now_apps.entry(name.clone()).or_insert(AppNow { name, cpu: 0.0, gpu: 0.0 });
            e.cpu += cpu_dyn * t as f64 / cpu_sum.max(1) as f64;
            app_acc.entry(e.name.clone()).or_default().cpu_secs += t as f64 / 1e7;
        }
        if gpu_sum > 0.0 {
            for (&pid, &u) in &gpu_use {
                let name = procs.app_name(pid);
                let e = now_apps.entry(name.clone()).or_insert(AppNow { name, cpu: 0.0, gpu: 0.0 });
                e.gpu += gpu_dyn * u / gpu_sum;
            }
        }
        for a in now_apps.values() {
            let u = app_acc.entry(a.name.clone()).or_default();
            u.cpu_wh += a.cpu * h;
            u.gpu_wh += a.gpu * h;
        }
        let mut top: Vec<AppNow> = now_apps.into_values().filter(|a| a.cpu + a.gpu >= 0.05).collect();
        top.sort_by(|a, b| (b.cpu + b.gpu).total_cmp(&(a.cpu + a.gpu)));
        top.truncate(12);

        {
            let mut q = live.lock().unwrap();
            if q.history.len() >= HISTORY_LEN {
                q.history.pop_front();
            }
            q.history.push_back(sample);
            q.apps = top;
        }

        if last_flush.elapsed() >= Duration::from_secs(FLUSH_SECS) {
            flush(&con, &mut acc, acc_start);
            store::flush_apps(&con, acc_start, &app_acc);
            app_acc.clear();
            acc_start = now;
            last_flush = Instant::now();
            if last_backup.elapsed() >= Duration::from_secs(86400) {
                store::backup(&con);
                last_backup = Instant::now();
            }
        }
    }
}
