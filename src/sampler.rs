use crate::platform::{self, GpuProcs, Meter, ProcTracker};
use crate::store::{self, AppUse, Row, Settings};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const SAMPLE_SECS: u64 = 2;
const FLUSH_SECS: u64 = 30;
const HISTORY_LEN: usize = (3600 / SAMPLE_SECS) as usize;
const GAP_SECS: f64 = 20.0;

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
    let mut meter = Meter::new();
    meter.read();
    let mut procs = ProcTracker::new();
    let mut gpu_procs = GpuProcs::new();
    procs.sample();
    let mut app_acc: HashMap<String, AppUse> = HashMap::new();
    let mut prev = platform::cpu_times();
    let mut timeout = platform::display_timeout_secs();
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
            prev = platform::cpu_times();
            meter.read();
            procs.sample();
            if let Some(g) = gpu_procs.as_mut() {
                g.sample();
            }
            continue;
        }

        let cur = platform::cpu_times();
        let (di, dt) = (cur.0.saturating_sub(prev.0), cur.1.saturating_sub(prev.1));
        prev = cur;
        let load = if dt > 0 { (1.0 - di as f64 / dt as f64).clamp(0.0, 1.0) * 100.0 } else { 0.0 };
        let reading = meter.read();

        if timeout_checked.elapsed() > Duration::from_secs(600) {
            timeout = platform::display_timeout_secs();
            timeout_checked = Instant::now();
        }
        let mon_on = timeout == 0.0 || platform::user_idle_secs() < timeout;
        let eff = s.get("psu_eff").max(0.5);
        let est_cpu = s.get("cpu_idle_w") + (s.get("cpu_max_w") - s.get("cpu_idle_w")).max(0.0) * load / 100.0;
        let cpu_raw = reading.cpu_w.unwrap_or(est_cpu);
        let gpu_raw = reading.gpu_w.unwrap_or(0.0);
        let (cpu, gpu, sys, cpu_dyn) = match reading.total_w {
            Some(total) => (cpu_raw, gpu_raw, (total - cpu_raw - gpu_raw).max(0.0), cpu_raw),
            None => {
                let dynamic = if reading.cpu_w.is_some() { cpu_raw } else { (cpu_raw - s.get("cpu_idle_w")).max(0.0) };
                (cpu_raw / eff, gpu_raw / eff, s.get("sys_w") / eff, dynamic / eff)
            }
        };
        let sample = Sample {
            ts: now,
            cpu,
            gpu,
            sys,
            mon: if mon_on { s.get("mon_on_w") } else { s.get("mon_standby_w") },
            load,
            gpu_raw,
            gpu_util: reading.gpu_util.unwrap_or(-1.0),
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

        let gpu_dyn = (gpu_raw - s.get("gpu_idle_w")).max(0.0) / eff;
        let cpu_use = procs.sample();
        let gpu_use = gpu_procs.as_mut().map(|g| g.sample()).unwrap_or_default();
        let cpu_sum: u64 = cpu_use.per_pid.values().sum();
        let cpu_denom = cpu_use.busy.unwrap_or(0).max(cpu_sum).max(1) as f64;
        let gpu_sum: f64 = gpu_use.values().sum();
        let mut now_apps: HashMap<String, AppNow> = HashMap::new();
        for (&pid, &t) in &cpu_use.per_pid {
            let name = procs.app_name(pid);
            let e = now_apps.entry(name.clone()).or_insert(AppNow { name, cpu: 0.0, gpu: 0.0 });
            e.cpu += cpu_dyn * t as f64 / cpu_denom;
            app_acc.entry(e.name.clone()).or_default().cpu_secs += t as f64 * cpu_use.unit_secs;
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
