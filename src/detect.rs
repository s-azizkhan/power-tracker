use crate::platform::{self, Hardware};
use serde_json::{Value, json};

/// First token with digits, split into (number, lowercase suffix), e.g. "9800X3D" -> (9800, "x3d").
fn model_token(tokens: &[String]) -> Option<(u32, String)> {
    tokens.iter().find_map(|t| {
        let digits: String = t.chars().take_while(|c| c.is_ascii_digit()).collect();
        (digits.len() >= 3).then(|| (digits.parse().unwrap_or(0), t[digits.len()..].to_string()))
    })
}

/// Rated CPU power (TDP) in watts, from the model name. Returns (tdp, is_mobile_part, amd_chiplet_desktop).
pub fn cpu_tdp(name: &str, laptop: bool) -> (f64, bool, bool) {
    let n = name.to_lowercase().replace(['(', ')', ',', '-'], " ");
    let tokens: Vec<String> = n.split_whitespace().map(String::from).collect();
    let has = |t: &str| tokens.iter().any(|x| x == t);
    let fallback = if laptop { (28.0, true, false) } else { (65.0, false, false) };
    let Some((num, suffix)) = model_token(&tokens) else { return fallback };

    if n.contains("ryzen") {
        if n.contains("ryzen ai") || has("hx") || has("hs") {
            let tdp = if has("hx") || suffix == "hx" { 55.0 } else if has("hs") || suffix == "hs" { 35.0 } else { 28.0 };
            return (tdp, true, false);
        }
        let tier = tokens.iter().position(|t| t == "ryzen").and_then(|i| tokens.get(i + 1)).and_then(|t| t.parse::<u32>().ok()).unwrap_or(5);
        let series = num / 1000;
        return match suffix.as_str() {
            "hx" => (55.0, true, false),
            "hs" => (35.0, true, false),
            "h" => (45.0, true, false),
            "u" => (28.0, true, false),
            "x3d" => (120.0, false, true),
            "x" | "xt" if series >= 7 => (if tier >= 9 { 170.0 } else { 105.0 }, false, true),
            "x" | "xt" => (if tier >= 7 { 105.0 } else { 65.0 }, false, true),
            "g" | "gt" => (65.0, false, false),
            "ge" => (35.0, false, false),
            _ => (65.0, false, !laptop),
        };
    }
    if n.contains("intel") || n.contains("core") {
        let ultra = n.contains("ultra");
        return match suffix.as_str() {
            "k" | "kf" | "ks" => (125.0, false, false),
            "t" => (35.0, false, false),
            "hx" => (55.0, true, false),
            "h" => (if ultra { 28.0 } else { 45.0 }, true, false),
            "p" => (28.0, true, false),
            "u" => (15.0, true, false),
            "v" => (17.0, true, false),
            "y" => (9.0, true, false),
            "f" | "" if !laptop => (65.0, false, false),
            _ => fallback,
        };
    }
    fallback
}

/// Low end (5th percentile) of measured GPU watts over the last hour.
pub fn gpu_idle_from(live: &crate::sampler::Live) -> Option<f64> {
    let mut v: Vec<f64> = live.lock().unwrap().history.iter().map(|s| s.gpu_raw).filter(|w| *w > 0.0).collect();
    if v.len() < 5 {
        return None;
    }
    v.sort_by(f64::total_cmp);
    Some(v[v.len() / 20])
}

/// On a fresh install, wait for some GPU readings, then save detected values once.
pub fn first_run(live: crate::sampler::Live, settings: std::sync::Arc<std::sync::RwLock<crate::store::Settings>>) {
    std::thread::sleep(std::time::Duration::from_secs(45));
    let s = suggest(gpu_idle_from(&live));
    if let Ok(con) = crate::store::open() {
        let mut st = settings.write().unwrap();
        let _ = crate::store::save_settings(&con, &s["values"], &mut st);
    }
}

fn round_half(v: f64) -> f64 {
    (v * 2.0).round() / 2.0
}

fn monitor_watts(m: &platform::Monitor) -> f64 {
    if m.internal { 3.0 + 0.15 * m.diag_in } else { (1.15 * m.diag_in).clamp(10.0, 80.0) }
}

/// Suggested watt settings for this machine, plus what was detected.
pub fn suggest(gpu_idle_measured: Option<f64>) -> Value {
    let hw: Hardware = platform::detect_hardware();
    let form = if hw.laptop { "laptop" } else { "desktop" };
    let mut info = vec![format!(
        "{} ({}{form})",
        if hw.cpu.is_empty() { "Unknown CPU" } else { &hw.cpu },
        if hw.cores > 0 { format!("{} cores, ", hw.cores) } else { String::new() }
    )];

    if platform::PLATFORM == "macos" {
        info.push("Power is measured by macOS, so these only apply if measurement isn't available.".into());
        return json!({
            "values": {
                "cpu_idle_w": platform::DEFAULT_CPU_IDLE_W, "cpu_max_w": platform::DEFAULT_CPU_MAX_W,
                "sys_w": platform::DEFAULT_SYS_W, "sleep_w": if hw.laptop { 0.5 } else { 1.5 },
            },
            "info": info,
        });
    }

    let (tdp, mobile, chiplet) = cpu_tdp(&hw.cpu, hw.laptop);
    let laptop = hw.laptop || mobile;
    let cpu_max = round_half(tdp * if laptop { 1.5 } else { 1.2 });
    let cpu_idle = if laptop { 3.0 } else if chiplet { 25.0 } else { 10.0 };
    info.push(format!("Rated CPU power about {tdp:.0} W, so {cpu_idle:.0} W idle to {cpu_max:.0} W at full load"));

    let nvidia = hw.gpus.iter().find(|g| g.to_lowercase().contains("nvidia"));
    let gpu_idle = match (gpu_idle_measured, nvidia) {
        (Some(w), _) => {
            info.push(format!("{}: idle {w:.1} W measured", nvidia.map(String::as_str).unwrap_or("GPU")));
            round_half(w)
        }
        (None, Some(g)) => {
            info.push(format!("{g}: idle not measured yet, using 10 W"));
            10.0
        }
        (None, None) => {
            let other = hw.gpus.iter().find(|g| {
                let l = g.to_lowercase();
                (l.contains("radeon rx") || l.contains("arc a") || l.contains("arc b")) && !l.contains("graphics")
            });
            if let Some(g) = other {
                info.push(format!("{g}: power can't be read on Windows (only NVIDIA cards can), so it's counted in rest of system"));
            }
            0.0
        }
    };

    let mut sys_w: f64 = if laptop { 6.0 } else { 25.0 };
    if !laptop
        && nvidia.is_none()
        && hw.gpus.iter().any(|g| {
            let l = g.to_lowercase();
            l.contains("radeon rx") || l.contains("arc a") || l.contains("arc b")
        })
    {
        sys_w += 20.0;
    }

    let (mon_on, mon_standby) = if hw.monitors.is_empty() {
        info.push(format!("No monitor size reported, using a typical {}", if laptop { "laptop screen" } else { "24-inch monitor" }));
        (if laptop { 5.0 } else { 28.0 }, 0.5)
    } else {
        let list: Vec<String> = hw
            .monitors
            .iter()
            .map(|m| format!("{:.0}\" {} (~{:.0} W)", m.diag_in, if m.internal { "built-in" } else { "monitor" }, monitor_watts(m)))
            .collect();
        info.push(format!("Screens: {}", list.join(", ")));
        let on: f64 = hw.monitors.iter().map(monitor_watts).sum();
        (round_half(on), 0.5 * hw.monitors.iter().filter(|m| !m.internal).count().max(1) as f64)
    };

    json!({
        "values": {
            "cpu_idle_w": cpu_idle,
            "cpu_max_w": cpu_max,
            "gpu_idle_w": gpu_idle,
            "sys_w": sys_w,
            "psu_eff": if laptop { 0.9 } else { 0.88 },
            "mon_on_w": mon_on,
            "mon_standby_w": mon_standby,
            "sleep_w": if laptop { 1.0 } else { 3.0 },
        },
        "info": info,
    })
}

#[cfg(test)]
mod tests {
    use super::cpu_tdp;

    #[test]
    fn tdp_rules() {
        let t = |n: &str, l: bool| cpu_tdp(n, l).0;
        assert_eq!(t("AMD Ryzen 7 9800X3D 8-Core Processor", false), 120.0);
        assert_eq!(t("AMD Ryzen 9 7950X 16-Core Processor", false), 170.0);
        assert_eq!(t("AMD Ryzen 5 7600X 6-Core Processor", false), 105.0);
        assert_eq!(t("AMD Ryzen 5 5600X 6-Core Processor", false), 65.0);
        assert_eq!(t("AMD Ryzen 5 5600G with Radeon Graphics", false), 65.0);
        assert_eq!(t("AMD Ryzen 7 7840HS w/ Radeon 780M Graphics", true), 35.0);
        assert_eq!(t("AMD Ryzen AI 9 HX 370 w/ Radeon 890M", true), 55.0);
        assert_eq!(t("13th Gen Intel(R) Core(TM) i7-13700K", false), 125.0);
        assert_eq!(t("12th Gen Intel(R) Core(TM) i5-12400F", false), 65.0);
        assert_eq!(t("13th Gen Intel(R) Core(TM) i7-1355U", true), 15.0);
        assert_eq!(t("Intel(R) Core(TM) Ultra 7 155H", true), 28.0);
        assert_eq!(t("Intel(R) Core(TM) Ultra 7 258V", true), 17.0);
        assert_eq!(t("Intel(R) Core(TM) Ultra 9 285K", false), 125.0);
        assert_eq!(t("Some Unknown CPU", true), 28.0);
    }
}
