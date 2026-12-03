use crate::platform::{self, autostart_on, set_autostart};
use crate::sampler::Live;
use crate::store::{self, Settings};
use std::io::Read;
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::window::{Theme, WindowBuilder};
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

pub const TITLE: &str = "Power Tracker";
const WINDOW_LOCK: &str = "127.0.0.1:47879";
const ICON32: &[u8] = include_bytes!("../assets/icon32.rgba");
const ICON64: &[u8] = include_bytes!("../assets/icon64.rgba");
#[cfg(target_os = "macos")]
const TRAY_TEMPLATE: &[u8] = include_bytes!("../assets/tray_template32.rgba");
const LOGIN_LABEL: &str = if cfg!(target_os = "macos") { "Start at login" } else { "Start with Windows" };

enum UserEvent {
    Menu(MenuEvent),
    Tray(TrayIconEvent),
}

/// Asks a running window to come to the front. True if one answered.
fn poke_existing_window() -> bool {
    platform::focus_existing_window(TITLE)
        || TcpStream::connect_timeout(&WINDOW_LOCK.parse().unwrap(), Duration::from_millis(300)).is_ok()
}

fn open_window() {
    if !poke_existing_window() {
        if let Ok(me) = std::env::current_exe() {
            let _ = std::process::Command::new(me).arg("--window").spawn();
        }
    }
}

fn money(sym: &str, v: f64) -> String {
    if v < 100.0 { format!("{sym}{v:.2}") } else { format!("{sym}{v:.0}") }
}

fn tray_icon() -> (tray_icon::Icon, bool) {
    #[cfg(target_os = "macos")]
    return (tray_icon::Icon::from_rgba(TRAY_TEMPLATE.to_vec(), 32, 32).expect("icon"), true);
    #[cfg(not(target_os = "macos"))]
    return (tray_icon::Icon::from_rgba(ICON32.to_vec(), 32, 32).expect("icon"), false);
}

pub fn run_tray(live: Live, settings: Arc<RwLock<Settings>>) {
    #[allow(unused_mut)]
    let mut event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    #[cfg(target_os = "macos")]
    {
        use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};
        event_loop.set_activation_policy(ActivationPolicy::Accessory);
    }
    let proxy = event_loop.create_proxy();
    MenuEvent::set_event_handler(Some(move |e| {
        let _ = proxy.send_event(UserEvent::Menu(e));
    }));
    let proxy = event_loop.create_proxy();
    TrayIconEvent::set_event_handler(Some(move |e| {
        let _ = proxy.send_event(UserEvent::Tray(e));
    }));

    let open = MenuItem::new("Open Power Tracker", true, None);
    let auto = CheckMenuItem::new(LOGIN_LABEL, true, autostart_on(), None);
    let quit = MenuItem::new("Quit (stops tracking)", true, None);
    let menu = Menu::new();
    let _ = menu.append_items(&[&open, &auto, &PredefinedMenuItem::separator(), &quit]);

    let (icon, template) = tray_icon();
    let mut tray = None;
    let mut today: Option<f64> = None;
    let mut today_at = Instant::now() - Duration::from_secs(60);

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::WaitUntil(Instant::now() + Duration::from_secs(2));
        match event {
            Event::NewEvents(StartCause::Init) => {
                tray = TrayIconBuilder::new()
                    .with_icon(icon.clone())
                    .with_icon_as_template(template)
                    .with_tooltip(TITLE)
                    .with_menu(Box::new(menu.clone()))
                    .with_menu_on_left_click(cfg!(target_os = "macos"))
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
                    if cfg!(target_os = "macos") {
                        t.set_title(Some(format!("{w:.0} W")));
                    }
                }
            }
            Event::Reopen { .. } => open_window(),
            Event::UserEvent(UserEvent::Tray(TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. })) => {
                if !cfg!(target_os = "macos") {
                    open_window();
                }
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
    if poke_existing_window() {
        return;
    }
    let Ok(lock) = TcpListener::bind(WINDOW_LOCK) else { return };
    let event_loop = EventLoopBuilder::<()>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    std::thread::spawn(move || {
        for mut conn in lock.incoming().flatten() {
            let _ = conn.set_read_timeout(Some(Duration::from_millis(200)));
            let _ = conn.read(&mut [0u8; 1]);
            let _ = proxy.send_event(());
        }
    });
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
    let builder = wry::WebViewBuilder::new_with_web_context(&mut ctx).with_url(url).with_background_color(bg).with_devtools(false);
    #[cfg(windows)]
    let builder = {
        use wry::WebViewBuilderExtWindows;
        builder
            .with_additional_browser_args(
                "--disable-gpu --renderer-process-limit=1 --disable-extensions --disable-background-networking \
                 --disable-component-update --no-first-run \
                 --disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection,Translate,AutofillServerCommunication",
            )
            .with_browser_accelerator_keys(false)
    };
    let webview = builder.build(&window).expect("webview");

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(()) => {
                window.set_minimized(false);
                window.set_visible(true);
                window.set_focus();
            }
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => *control_flow = ControlFlow::Exit,
            #[cfg(windows)]
            Event::WindowEvent { event: WindowEvent::Resized(size), .. } => {
                use wry::{MemoryUsageLevel, WebViewExtWindows};
                let level = if size.width == 0 || size.height == 0 { MemoryUsageLevel::Low } else { MemoryUsageLevel::Normal };
                let _ = webview.set_memory_usage_level(level);
            }
            _ => {}
        }
        let _ = &webview;
    });
}
