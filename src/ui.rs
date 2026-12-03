use crate::sampler::{Live, NO_WINDOW};
use crate::store::{self, Settings};
use std::os::windows::process::CommandExt;
use std::process::Command;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::window::{Theme, WindowBuilder};
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use wry::{MemoryUsageLevel, WebViewBuilderExtWindows, WebViewExtWindows};
use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, SW_RESTORE, SetForegroundWindow, ShowWindow};

pub const TITLE: &str = "Power Tracker";
pub const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const ICON32: &[u8] = include_bytes!("../assets/icon32.rgba");
const ICON64: &[u8] = include_bytes!("../assets/icon64.rgba");

enum UserEvent {
    Menu(MenuEvent),
    Tray(TrayIconEvent),
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

pub fn focus_existing_window() -> bool {
    unsafe {
        let h = FindWindowW(std::ptr::null(), wide(TITLE).as_ptr());
        if h.is_null() {
            return false;
        }
        ShowWindow(h, SW_RESTORE);
        SetForegroundWindow(h);
        true
    }
}

fn open_window() {
    if !focus_existing_window() {
        if let Ok(me) = std::env::current_exe() {
            let _ = Command::new(me).arg("--window").spawn();
        }
    }
}

pub fn autostart_on() -> bool {
    Command::new("reg")
        .args(["query", RUN_KEY, "/v", "PowerTracker"])
        .creation_flags(NO_WINDOW)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

pub fn set_autostart(on: bool) {
    let mut c = Command::new("reg");
    if on {
        let exe = std::env::current_exe().unwrap_or_default();
        c.args(["add", RUN_KEY, "/v", "PowerTracker", "/t", "REG_SZ", "/d", &format!("\"{}\" --background", exe.display()), "/f"]);
    } else {
        c.args(["delete", RUN_KEY, "/v", "PowerTracker", "/f"]);
    }
    let _ = c.creation_flags(NO_WINDOW).output();
}

fn money(sym: &str, v: f64) -> String {
    if v < 100.0 { format!("{sym}{v:.2}") } else { format!("{sym}{v:.0}") }
}

pub fn run_tray(live: Live, settings: Arc<RwLock<Settings>>) {
    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    MenuEvent::set_event_handler(Some(move |e| {
        let _ = proxy.send_event(UserEvent::Menu(e));
    }));
    let proxy = event_loop.create_proxy();
    TrayIconEvent::set_event_handler(Some(move |e| {
        let _ = proxy.send_event(UserEvent::Tray(e));
    }));

    let open = MenuItem::new("Open Power Tracker", true, None);
    let auto = CheckMenuItem::new("Start with Windows", true, autostart_on(), None);
    let quit = MenuItem::new("Quit (stops tracking)", true, None);
    let menu = Menu::new();
    let _ = menu.append_items(&[&open, &auto, &PredefinedMenuItem::separator(), &quit]);

    let icon = tray_icon::Icon::from_rgba(ICON32.to_vec(), 32, 32).expect("icon");
    let mut tray = None;
    let mut today: Option<f64> = None;
    let mut today_at = Instant::now() - Duration::from_secs(60);

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::WaitUntil(Instant::now() + Duration::from_secs(2));
        match event {
            Event::NewEvents(StartCause::Init) => {
                tray = TrayIconBuilder::new()
                    .with_icon(icon.clone())
                    .with_tooltip(TITLE)
                    .with_menu(Box::new(menu.clone()))
                    .with_menu_on_left_click(false)
                    .build()
                    .ok();
            }
            Event::NewEvents(StartCause::ResumeTimeReached { .. }) => {
                let st = settings.read().unwrap().clone();
                let sym = store::currency_symbol(&st.currency);
                if today_at.elapsed() >= Duration::from_secs(30) {
                    if let Some(v) = store::open().ok().and_then(|c| store::summary(&c, &st).ok()) {
                        today = v["today"]["cost"].as_f64();
                    }
                    auto.set_checked(autostart_on());
                    today_at = Instant::now();
                }
                let now = live.lock().unwrap().history.back().map(|s| s.total());
                if let (Some(t), Some(w)) = (tray.as_ref(), now) {
                    let today = today.map(|c| money(&sym, c)).unwrap_or_else(|| "–".into());
                    let per_hour = money(&sym, w / 1000.0 * st.get("rate"));
                    let _ = t.set_tooltip(Some(format!("{TITLE}\n{w:.0} W now · {per_hour}/hour\nToday {today}")));
                }
            }
            Event::UserEvent(UserEvent::Tray(TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. })) => {
                open_window();
            }
            Event::UserEvent(UserEvent::Menu(e)) => {
                if e.id == *open.id() {
                    open_window();
                } else if e.id == *auto.id() {
                    set_autostart(auto.is_checked());
                } else if e.id == *quit.id() {
                    tray.take();
                    std::process::exit(0);
                }
            }
            _ => {}
        }
    });
}

pub fn run_window(url: &str) {
    if focus_existing_window() {
        return;
    }
    let event_loop = EventLoopBuilder::<()>::with_user_event().build();
    let icon = tao::window::Icon::from_rgba(ICON64.to_vec(), 64, 64).ok();
    let window = WindowBuilder::new()
        .with_title(TITLE)
        .with_inner_size(tao::dpi::LogicalSize::new(1320.0, 920.0))
        .with_min_inner_size(tao::dpi::LogicalSize::new(720.0, 520.0))
        .with_window_icon(icon)
        .build(&event_loop)
        .expect("window");
    let bg = if window.theme() == Theme::Dark { (13, 13, 13, 255) } else { (249, 249, 247, 255) };
    let mut ctx = wry::WebContext::new(Some(store::data_dir().join("webview")));
    let webview = wry::WebViewBuilder::new_with_web_context(&mut ctx)
        .with_url(url)
        .with_background_color(bg)
        .with_devtools(false)
        .with_additional_browser_args(
            "--disable-gpu --renderer-process-limit=1 --disable-extensions --disable-background-networking \
             --disable-component-update --no-first-run \
             --disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection,Translate,AutofillServerCommunication",
        )
        .with_browser_accelerator_keys(false)
        .build(&window)
        .expect("webview");

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        if let Event::WindowEvent { event, .. } = event {
            match event {
                WindowEvent::CloseRequested => *control_flow = ControlFlow::Exit,
                WindowEvent::Resized(size) => {
                    let level = if size.width == 0 || size.height == 0 { MemoryUsageLevel::Low } else { MemoryUsageLevel::Normal };
                    let _ = webview.set_memory_usage_level(level);
                }
                _ => {}
            }
        }
    });
}
