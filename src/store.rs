use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

pub const FIELDS: &[(&str, f64, f64, f64)] = &[
    ("rate", 6.0, 0.0, 1000.0),
    ("fixed_monthly", 0.0, 0.0, 1_000_000.0),
    ("cpu_idle_w", crate::platform::DEFAULT_CPU_IDLE_W, 0.0, 1000.0),
    ("cpu_max_w", crate::platform::DEFAULT_CPU_MAX_W, 1.0, 1000.0),
    ("gpu_idle_w", 8.0, 0.0, 500.0),
    ("sys_w", crate::platform::DEFAULT_SYS_W, 0.0, 1000.0),
    ("psu_eff", 0.88, 0.5, 1.0),
    ("mon_on_w", crate::platform::DEFAULT_MONITOR_W, 0.0, 1000.0),
    ("mon_standby_w", 0.5, 0.0, 100.0),
    ("sleep_w", 3.0, 0.0, 100.0),
];

pub const DEFAULT_CURRENCY: &str = "INR";

#[derive(Clone)]
pub struct Settings {
    pub nums: BTreeMap<String, f64>,
    pub currency: String,
}

impl Settings {
    pub fn get(&self, k: &str) -> f64 {
        self.nums.get(k).copied().unwrap_or(0.0)
    }

    pub fn to_json(&self) -> Value {
        let mut v = json!(self.nums);
        v["currency"] = json!(self.currency);
        v
    }
}

pub fn currency_symbol(code: &str) -> String {
    match code {
        "INR" => "₹", "USD" => "$", "EUR" => "€", "GBP" => "£", "JPY" | "CNY" => "¥", "KRW" => "₩",
        "AUD" => "A$", "CAD" => "C$", "SGD" => "S$", "NZD" => "NZ$", "HKD" => "HK$", "MXN" => "MX$",
        "BRL" => "R$", "ZAR" => "R", "RUB" => "₽", "TRY" => "₺", "PHP" => "₱", "NGN" => "₦",
        "BDT" => "৳", "IDR" => "Rp", "MYR" => "RM", "THB" => "฿", "VND" => "₫", "ILS" => "₪", "UAH" => "₴",
        "PKR" | "LKR" | "NPR" => "Rs ",
        other => return format!("{other} "),
    }
    .to_string()
}

pub fn data_dir() -> PathBuf {
    crate::platform::data_dir()
}

pub fn open() -> rusqlite::Result<Connection> {
    let dir = data_dir();
    let _ = std::fs::create_dir_all(&dir);
    let con = Connection::open(dir.join("power.db"))?;
    con.busy_timeout(std::time::Duration::from_secs(5))?;
    con.execute_batch(
        "PRAGMA journal_mode=WAL;
         PRAGMA synchronous=NORMAL;
         CREATE TABLE IF NOT EXISTS log(
           ts INTEGER NOT NULL, secs REAL NOT NULL,
           cpu_wh REAL NOT NULL, gpu_wh REAL NOT NULL, sys_wh REAL NOT NULL, mon_wh REAL NOT NULL,
           cpu_load REAL, gpu_w REAL, kind TEXT NOT NULL);
         CREATE INDEX IF NOT EXISTS log_ts ON log(ts);
         CREATE TABLE IF NOT EXISTS settings(key TEXT PRIMARY KEY, value REAL NOT NULL);
         CREATE TABLE IF NOT EXISTS prefs(key TEXT PRIMARY KEY, value TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS app_log(
           hour INTEGER NOT NULL, app TEXT NOT NULL,
           cpu_wh REAL NOT NULL, gpu_wh REAL NOT NULL, cpu_secs REAL NOT NULL,
           PRIMARY KEY(hour, app)) WITHOUT ROWID;",
    )?;
    Ok(con)
}

pub fn settings_empty(con: &Connection) -> bool {
    con.query_row("SELECT COUNT(*) FROM settings", [], |r| r.get::<_, i64>(0)).map(|n| n == 0).unwrap_or(false)
}

pub fn load_settings(con: &Connection) -> Settings {
    let mut m = BTreeMap::new();
    for (k, def, _, _) in FIELDS {
        let v: Option<f64> = con
            .query_row("SELECT value FROM settings WHERE key=?1", [k], |r| r.get(0))
            .optional()
            .ok()
            .flatten();
        m.insert(k.to_string(), v.unwrap_or(*def));
    }
    let currency: Option<String> =
        con.query_row("SELECT value FROM prefs WHERE key='currency'", [], |r| r.get(0)).optional().ok().flatten();
    Settings { nums: m, currency: currency.unwrap_or_else(|| DEFAULT_CURRENCY.into()) }
}

pub fn save_settings(con: &Connection, input: &Value, current: &mut Settings) -> Result<(), String> {
    let obj = input.as_object().ok_or("expected a JSON object")?;
    let mut next = current.clone();
    for (k, v) in obj {
        if k == "currency" {
            let c = v.as_str().unwrap_or("").trim().to_ascii_uppercase();
            if c.len() != 3 || !c.chars().all(|ch| ch.is_ascii_uppercase()) {
                return Err("currency must be a 3-letter code like INR or USD".into());
            }
            next.currency = c;
            continue;
        }
        let (_, _, min, max) = FIELDS.iter().find(|f| f.0 == k).ok_or(format!("unknown setting {k}"))?;
        let n = v.as_f64().ok_or(format!("{k} must be a number"))?;
        if !(n >= *min && n <= *max) {
            return Err(format!("{k} must be between {min} and {max}"));
        }
        next.nums.insert(k.clone(), n);
    }
    for (k, v) in &next.nums {
        con.execute(
            "INSERT INTO settings(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=?2",
            params![k, v],
        )
        .map_err(|e| e.to_string())?;
    }
    con.execute(
        "INSERT INTO prefs(key,value) VALUES('currency',?1) ON CONFLICT(key) DO UPDATE SET value=?1",
        [&next.currency],
    )
    .map_err(|e| e.to_string())?;
    *current = next;
    Ok(())
}

pub struct Row {
    pub ts: i64,
    pub secs: f64,
    pub cpu_wh: f64,
    pub gpu_wh: f64,
    pub sys_wh: f64,
    pub mon_wh: f64,
    pub cpu_load: f64,
    pub gpu_w: f64,
    pub kind: &'static str,
}

pub fn insert(con: &Connection, r: &Row) -> rusqlite::Result<()> {
    con.execute(
        "INSERT INTO log VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
        params![r.ts, r.secs, r.cpu_wh, r.gpu_wh, r.sys_wh, r.mon_wh, r.cpu_load, r.gpu_w, r.kind],
    )?;
    Ok(())
}

pub fn insert_gap(con: &Connection, start: f64, secs: f64, watts: f64, kind: &'static str) {
    let _ = insert(
        con,
        &Row { ts: start as i64, secs, cpu_wh: 0.0, gpu_wh: 0.0, sys_wh: watts * secs / 3600.0, mon_wh: 0.0, cpu_load: 0.0, gpu_w: 0.0, kind },
    );
}

#[derive(Default, Clone, Copy)]
pub struct AppUse {
    pub cpu_wh: f64,
    pub gpu_wh: f64,
    pub cpu_secs: f64,
}

pub fn flush_apps(con: &Connection, ts: f64, apps: &HashMap<String, AppUse>) {
    let off: i64 = con
        .query_row("SELECT CAST(strftime('%s','now','localtime') AS INTEGER) - CAST(strftime('%s','now') AS INTEGER)", [], |r| r.get(0))
        .unwrap_or(0);
    let hour = (ts as i64 + off).div_euclid(3600) * 3600 - off;
    let Ok(tx) = con.unchecked_transaction() else { return };
    for (app, u) in apps {
        if u.cpu_wh + u.gpu_wh < 1e-6 {
            continue;
        }
        let _ = tx.execute(
            "INSERT INTO app_log VALUES(?1,?2,?3,?4,?5) ON CONFLICT(hour,app) DO UPDATE SET
               cpu_wh=cpu_wh+excluded.cpu_wh, gpu_wh=gpu_wh+excluded.gpu_wh, cpu_secs=cpu_secs+excluded.cpu_secs",
            params![hour, app, u.cpu_wh, u.gpu_wh, u.cpu_secs],
        );
    }
    let _ = tx.commit();
}

pub fn apps(con: &Connection, days: i64) -> rusqlite::Result<Value> {
    let offset = format!("-{} days", days.clamp(1, 3660) - 1);
    let start: i64 = con.query_row(
        "SELECT CAST(strftime('%s','now','localtime','start of day',?1,'utc') AS INTEGER)",
        [&offset],
        |r| r.get(0),
    )?;
    let mut st = con.prepare(
        "SELECT app, SUM(cpu_wh), SUM(gpu_wh), SUM(cpu_secs) FROM app_log WHERE hour >= ?1
         GROUP BY app ORDER BY SUM(cpu_wh+gpu_wh) DESC",
    )?;
    let rows: Vec<Value> = st
        .query_map([start], |r| {
            Ok(json!({"app": r.get::<_, String>(0)?, "cpu_wh": r.get::<_, f64>(1)?, "gpu_wh": r.get::<_, f64>(2)?, "cpu_secs": r.get::<_, f64>(3)?}))
        })?
        .collect::<Result<_, _>>()?;
    let total_wh: f64 = con.query_row(&format!("SELECT COALESCE(SUM({TOTAL}),0) FROM log WHERE ts >= ?1"), [start], |r| r.get(0))?;
    let app_wh: f64 = rows.iter().map(|r| r["cpu_wh"].as_f64().unwrap_or(0.0) + r["gpu_wh"].as_f64().unwrap_or(0.0)).sum();
    Ok(json!({"rows": rows, "total_wh": total_wh, "baseline_wh": (total_wh - app_wh).max(0.0)}))
}

pub fn last_end(con: &Connection) -> Option<f64> {
    con.query_row("SELECT MAX(ts + secs) FROM log", [], |r| r.get::<_, Option<f64>>(0)).ok().flatten()
}

pub fn backup(con: &Connection) {
    let path = data_dir().join("power-backup.db");
    let tmp = data_dir().join("power-backup.tmp");
    let _ = std::fs::remove_file(&tmp);
    if con.execute("VACUUM INTO ?1", [tmp.to_string_lossy()]).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

const TOTAL: &str = "cpu_wh+gpu_wh+sys_wh+mon_wh";

fn kwh_since(con: &Connection, from: &str, to: Option<&str>) -> rusqlite::Result<(f64, f64)> {
    let to_clause = to.map(|t| format!("AND ts < CAST(strftime('%s','now','localtime',{t},'utc') AS INTEGER)")).unwrap_or_default();
    con.query_row(
        &format!(
            "SELECT COALESCE(SUM({TOTAL}),0)/1000.0, COALESCE(SUM(CASE WHEN kind='on' THEN secs END),0)/3600.0
             FROM log WHERE ts >= CAST(strftime('%s','now','localtime',{from},'utc') AS INTEGER) {to_clause}"
        ),
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
}

pub fn summary(con: &Connection, s: &Settings) -> rusqlite::Result<Value> {
    let rate = s.get("rate");
    let fixed = s.get("fixed_monthly");
    let (today, today_h) = kwh_since(con, "'start of day'", None)?;
    let (yday, _) = kwh_since(con, "'start of day','-1 day'", Some("'start of day'"))?;
    let (month, month_h) = kwh_since(con, "'start of month'", None)?;
    let (last_month, _) = kwh_since(con, "'start of month','-1 month'", Some("'start of month'"))?;
    let first_in_month: Option<i64> = con.query_row(
        "SELECT MIN(ts) FROM log WHERE ts >= CAST(strftime('%s','now','localtime','start of month','utc') AS INTEGER)",
        [],
        |r| r.get(0),
    )?;
    let (days_in_month, now): (i64, i64) = con.query_row(
        "SELECT CAST(strftime('%d','now','localtime','start of month','+1 month','-1 day') AS INTEGER), CAST(strftime('%s','now') AS INTEGER)",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let (all_kwh, since): (f64, Option<i64>) =
        con.query_row(&format!("SELECT COALESCE(SUM({TOTAL}),0)/1000.0, MIN(ts) FROM log"), [], |r| Ok((r.get(0)?, r.get(1)?)))?;

    let tracked_days = first_in_month.map(|f| (now - f) as f64 / 86400.0).unwrap_or(0.0);
    let projected = if tracked_days >= 0.25 { Some(month / tracked_days * days_in_month as f64) } else { None };
    let avg_day = if tracked_days >= 0.25 { Some(month / tracked_days) } else { None };
    Ok(json!({
        "rate": rate,
        "currency": s.currency,
        "fixed_monthly": fixed,
        "today": {"kwh": today, "cost": today * rate, "hours": today_h},
        "yesterday": {"kwh": yday, "cost": yday * rate},
        "month": {"kwh": month, "cost": month * rate, "hours": month_h},
        "last_month": {"kwh": last_month, "cost": last_month * rate + if last_month > 0.0 { fixed } else { 0.0 }},
        "projected": projected.map(|k| json!({"kwh": k, "cost": k * rate + fixed})),
        "avg_day": avg_day.map(|k| json!({"kwh": k, "cost": k * rate})),
        "tracked_days": tracked_days,
        "days_in_month": days_in_month,
        "all_time": {"kwh": all_kwh, "cost": all_kwh * rate, "since": since},
    }))
}

fn parts(r: &rusqlite::Row, label: Value) -> rusqlite::Result<Value> {
    Ok(json!({"label": label, "cpu": r.get::<_, f64>(1)?, "gpu": r.get::<_, f64>(2)?, "sys": r.get::<_, f64>(3)?, "mon": r.get::<_, f64>(4)?}))
}

pub fn hourly(con: &Connection, day: Option<&str>) -> rusqlite::Result<Value> {
    let day = match day {
        Some(d) if d.len() == 10 && d.chars().all(|c| c.is_ascii_digit() || c == '-') => d.to_string(),
        _ => con.query_row("SELECT date('now','localtime')", [], |r| r.get(0))?,
    };
    let mut st = con.prepare(
        "SELECT CAST(strftime('%H',ts,'unixepoch','localtime') AS INTEGER) h,
                SUM(cpu_wh)/1000.0, SUM(gpu_wh)/1000.0, SUM(sys_wh)/1000.0, SUM(mon_wh)/1000.0
         FROM log
         WHERE ts >= CAST(strftime('%s',?1,'utc') AS INTEGER) AND ts < CAST(strftime('%s',?1,'+1 day','utc') AS INTEGER)
         GROUP BY h ORDER BY h",
    )?;
    let rows: Vec<Value> = st.query_map([&day], |r| parts(r, json!(r.get::<_, i64>(0)?)))?.collect::<Result<_, _>>()?;
    Ok(json!({"day": day, "rows": rows}))
}

pub fn daily(con: &Connection, days: i64) -> rusqlite::Result<Value> {
    let days = days.clamp(1, 3660);
    let mut st = con.prepare(
        "SELECT date(ts,'unixepoch','localtime') d,
                SUM(cpu_wh)/1000.0, SUM(gpu_wh)/1000.0, SUM(sys_wh)/1000.0, SUM(mon_wh)/1000.0,
                COALESCE(SUM(CASE WHEN kind='on' THEN secs END),0)/3600.0
         FROM log
         WHERE ts >= CAST(strftime('%s','now','localtime','start of day',?1,'utc') AS INTEGER)
         GROUP BY d ORDER BY d",
    )?;
    let offset = format!("-{} days", days - 1);
    let rows: Vec<Value> = st
        .query_map([&offset], |r| {
            let mut v = parts(r, json!(r.get::<_, String>(0)?))?;
            v["hours"] = json!(r.get::<_, f64>(5)?);
            Ok(v)
        })?
        .collect::<Result<_, _>>()?;
    let start: String = con.query_row("SELECT date('now','localtime',?1)", [&offset], |r| r.get(0))?;
    Ok(json!({"start": start, "days": days, "rows": rows}))
}

pub fn monthly(con: &Connection, s: &Settings) -> rusqlite::Result<Value> {
    let (rate, fixed) = (s.get("rate"), s.get("fixed_monthly"));
    let mut st = con.prepare(&format!(
        "SELECT strftime('%Y-%m',ts,'unixepoch','localtime') m, SUM({TOTAL})/1000.0,
                COALESCE(SUM(CASE WHEN kind='on' THEN secs END),0)/3600.0
         FROM log GROUP BY m ORDER BY m DESC LIMIT 36"
    ))?;
    let rows: Vec<Value> = st
        .query_map([], |r| {
            let kwh: f64 = r.get(1)?;
            Ok(json!({"month": r.get::<_, String>(0)?, "kwh": kwh, "hours": r.get::<_, f64>(2)?, "cost": kwh * rate + fixed}))
        })?
        .collect::<Result<_, _>>()?;
    Ok(json!(rows))
}

pub fn export_csv(con: &Connection) -> rusqlite::Result<String> {
    let mut st = con.prepare(
        "SELECT date(ts,'unixepoch','localtime') d, SUM(cpu_wh), SUM(gpu_wh), SUM(sys_wh), SUM(mon_wh),
                COALESCE(SUM(CASE WHEN kind='on' THEN secs END),0)/3600.0
         FROM log GROUP BY d ORDER BY d",
    )?;
    let mut out = String::from("date,cpu_kwh,gpu_kwh,system_kwh,monitor_kwh,total_kwh,hours_on\n");
    let mut q = st.query([])?;
    while let Some(r) = q.next()? {
        let v: Vec<f64> = (1..=4).map(|i| r.get::<_, f64>(i).unwrap_or(0.0) / 1000.0).collect();
        let total: f64 = v.iter().sum();
        out += &format!(
            "{},{:.4},{:.4},{:.4},{:.4},{:.4},{:.2}\n",
            r.get::<_, String>(0)?, v[0], v[1], v[2], v[3], total, r.get::<_, f64>(5)?
        );
    }
    Ok(out)
}
