#![windows_subsystem = "windows"]

mod apps;
mod sampler;
mod server;
mod store;
mod ui;

use std::net::{TcpListener, TcpStream};
use std::os::windows::process::CommandExt;
use std::process::Command;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};

const ADDR: &str = "127.0.0.1:47878";

fn main() {
    let cmd = std::env::args().nth(1).unwrap_or_default();
    match cmd.as_str() {
        "report" => cli(report),
        "install" => cli(install),
        "uninstall" => cli(uninstall),
        "--background" => background(),
        "--window" => ui::run_window(&url()),
        _ => launch(),
    }
}

fn url() -> String {
    format!("http://{ADDR}/")
}

fn cli(f: fn()) {
    unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    println!();
    f();
}

fn running() -> bool {
    TcpStream::connect_timeout(&ADDR.parse().unwrap(), Duration::from_millis(300)).is_ok()
}

fn launch() {
    if !running() {
        if let Ok(me) = std::env::current_exe() {
            let _ = Command::new(me).arg("--background").spawn();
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
    drop(con);
    let live: sampler::Live = Arc::new(Mutex::new(Default::default()));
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

fn start_menu(name: &str) -> Option<std::path::PathBuf> {
    std::env::var("APPDATA").ok().map(|a| std::path::PathBuf::from(a).join(r"Microsoft\Windows\Start Menu\Programs").join(name))
}

fn kill_others() {
    let _ = Command::new("taskkill")
        .args(["/F", "/IM", "power-tracker.exe", "/FI", &format!("PID ne {}", std::process::id())])
        .creation_flags(sampler::NO_WINDOW)
        .output();
    std::thread::sleep(Duration::from_millis(800));
}

fn install() {
    let dir = store::data_dir();
    let _ = std::fs::create_dir_all(&dir);
    let target = dir.join("power-tracker.exe");
    let me = std::env::current_exe().expect("exe path");
    kill_others();
    if me != target {
        if let Err(e) = std::fs::copy(&me, &target) {
            return println!("Copy failed: {e}");
        }
    }
    let ok = Command::new("reg")
        .args(["add", ui::RUN_KEY, "/v", "PowerTracker", "/t", "REG_SZ", "/d", &format!("\"{}\" --background", target.display()), "/f"])
        .creation_flags(sampler::NO_WINDOW)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if let Some(old) = start_menu("Power Tracker.url") {
        let _ = std::fs::remove_file(old);
    }
    let lnk_ok = start_menu("Power Tracker.lnk").is_some_and(|lnk| shortcut(&format!("'{}'", lnk.display()), &target, &dir));
    let desk_ok = shortcut("(Join-Path ([Environment]::GetFolderPath('Desktop')) 'Power Tracker.lnk')", &target, &dir);
    let _ = Command::new(&target).arg("--background").spawn();
    println!("Installed to {}", target.display());
    println!("Auto-start at login: {}", if ok { "on" } else { "FAILED" });
    println!("Start menu shortcut: {}", if lnk_ok { "Power Tracker" } else { "FAILED" });
    println!("Desktop shortcut: {}", if desk_ok { "Power Tracker" } else { "FAILED" });
}

fn powershell(script: &str) -> bool {
    Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .creation_flags(sampler::NO_WINDOW)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn shortcut(path_expr: &str, target: &std::path::Path, dir: &std::path::Path) -> bool {
    powershell(&format!(
        "$s=(New-Object -ComObject WScript.Shell).CreateShortcut({path_expr}); $s.TargetPath='{t}'; $s.WorkingDirectory='{d}'; $s.IconLocation='{t},0'; $s.Description='PC power and electricity bill tracker'; $s.Save()",
        t = target.display(),
        d = dir.display()
    ))
}

fn uninstall() {
    ui::set_autostart(false);
    kill_others();
    for name in ["Power Tracker.url", "Power Tracker.lnk"] {
        if let Some(p) = start_menu(name) {
            let _ = std::fs::remove_file(p);
        }
    }
    powershell("Remove-Item -LiteralPath (Join-Path ([Environment]::GetFolderPath('Desktop')) 'Power Tracker.lnk') -ErrorAction SilentlyContinue");
    println!("Auto-start removed and tracker stopped. History kept in {}", store::data_dir().display());
}
