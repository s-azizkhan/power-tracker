#![cfg_attr(windows, windows_subsystem = "windows")]

mod platform;
mod sampler;
mod server;
mod store;
mod detect;
mod ui;

use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

const ADDR: &str = "127.0.0.1:47878";

fn main() {
    let mut args = std::env::args().skip(1);
    let cmd = args.next().unwrap_or_default();
    match cmd.as_str() {
        "report" => cli(report),
        "install" => cli(platform::install),
        "uninstall" => cli(platform::uninstall),
        "bundle" => {
            platform::attach_console();
            platform::bundle(&args.next().map(PathBuf::from).unwrap_or_else(|| PathBuf::from(".")));
        }
        "--background" => background(),
        "--window" => ui::run_window(&url()),
        _ => launch(),
    }
}

fn url() -> String {
    format!("http://{ADDR}/")
}

fn cli(f: fn()) {
    platform::attach_console();
    println!();
    f();
}

fn running() -> bool {
    TcpStream::connect_timeout(&ADDR.parse().unwrap(), Duration::from_millis(300)).is_ok()
}

fn same_file(a: &std::path::Path, b: &std::path::Path) -> bool {
    match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(x), Ok(y)) if x.len() == y.len() => std::fs::read(a).ok() == std::fs::read(b).ok(),
        _ => false,
    }
}

/// Run from outside the install location (e.g. Downloads): install or upgrade, then hand over to the installed copy.
fn install_from_download() -> bool {
    let (Ok(me), target) = (std::env::current_exe(), platform::installed_exe()) else { return false };
    if me.canonicalize().ok() == target.canonicalize().ok() {
        return false;
    }
    if !same_file(&me, &target) || !platform::autostart_on() {
        platform::install();
    }
    let _ = std::process::Command::new(&target).spawn();
    true
}

fn launch() {
    if install_from_download() {
        return;
    }
    if !running() {
        if let Ok(me) = std::env::current_exe() {
            let _ = std::process::Command::new(me).arg("--background").spawn();
        }
        let t = Instant::now();
        while !running() && t.elapsed() < Duration::from_secs(8) {
            std::thread::sleep(Duration::from_millis(150));
        }
    }
    ui::run_window(&url());
}

fn background() {
    let Ok(listener) = TcpListener::bind(ADDR) else { return };
    let con = match store::open() {
        Ok(c) => c,
        Err(_) => return,
    };
    let settings = Arc::new(RwLock::new(store::load_settings(&con)));
    let fresh = store::settings_empty(&con);
    drop(con);
    let live: sampler::Live = Arc::new(Mutex::new(Default::default()));
    if fresh {
        let (live, settings) = (live.clone(), settings.clone());
        std::thread::spawn(move || detect::first_run(live, settings));
    }
    {
        let (live, settings) = (live.clone(), settings.clone());
        std::thread::spawn(move || sampler::run(live, settings));
    }
    {
        let (live, settings) = (live.clone(), settings.clone());
        std::thread::spawn(move || server::serve(listener, live, settings));
    }
    ui::run_tray(live, settings);
}

fn report() {
    let con = match store::open() {
        Ok(c) => c,
        Err(e) => return println!("Cannot open database: {e}"),
    };
    let st = store::load_settings(&con);
    let Ok(s) = store::summary(&con, &st) else { return println!("No data yet.") };
    let f = |v: &serde_json::Value| v.as_f64().unwrap_or(0.0);
    let cur = &st.currency;
    println!("Power tracker  ·  {cur} {}/unit  ·  data: {}", f(&s["rate"]), store::data_dir().display());
    for (name, key) in [("Today", "today"), ("Yesterday", "yesterday"), ("This month", "month"), ("Last month", "last_month"), ("All time", "all_time")] {
        println!("{name:<12} {:>8.2} units   {cur} {:>8.2}", f(&s[key]["kwh"]), f(&s[key]["cost"]));
    }
    match s["projected"].as_object() {
        Some(p) => println!("Projected    {:>8.1} units   {cur} {:>8.2}  (this month)", f(&p["kwh"]), f(&p["cost"])),
        None => println!("Projected    shows after ~6 hours of logging"),
    }
}
