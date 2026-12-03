use crate::sampler::Live;
use crate::store::{self, Settings};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, RwLock};
use std::time::Duration;

const PAGE: &str = include_str!("dashboard.html");

pub fn serve(listener: TcpListener, live: Live, settings: Arc<RwLock<Settings>>) {
    let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
    for stream in listener.incoming().flatten() {
        let (live, settings) = (live.clone(), settings.clone());
        std::thread::spawn(move || {
            let _ = handle(stream, port, live, settings);
        });
    }
}

fn respond(s: &mut TcpStream, status: &str, ctype: &str, body: &[u8], extra: &str) -> std::io::Result<()> {
    write!(
        s,
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n{extra}Connection: close\r\n\r\n",
        body.len()
    )?;
    s.write_all(body)
}

fn json_ok(s: &mut TcpStream, v: rusqlite::Result<Value>) -> std::io::Result<()> {
    match v {
        Ok(v) => respond(s, "200 OK", "application/json", v.to_string().as_bytes(), ""),
        Err(e) => respond(s, "500 Internal Server Error", "application/json", json!({"error": e.to_string()}).to_string().as_bytes(), ""),
    }
}

fn query_param<'a>(q: &'a str, key: &str) -> Option<&'a str> {
    q.split('&').filter_map(|kv| kv.split_once('=')).find(|(k, _)| *k == key).map(|(_, v)| v)
}

fn handle(mut s: TcpStream, port: u16, live: Live, settings: Arc<RwLock<Settings>>) -> std::io::Result<()> {
    s.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut reader = BufReader::new(s.try_clone()?);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let mut it = line.split_whitespace();
    let (method, target) = (it.next().unwrap_or(""), it.next().unwrap_or("/"));
    let (mut len, mut host, mut ctype) = (0usize, String::new(), String::new());
    loop {
        let mut h = String::new();
        if reader.read_line(&mut h)? == 0 || h.trim().is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            match k.trim().to_ascii_lowercase().as_str() {
                "content-length" => len = v.trim().parse().unwrap_or(0),
                "host" => host = v.trim().to_ascii_lowercase(),
                "content-type" => ctype = v.trim().to_ascii_lowercase(),
                _ => {}
            }
        }
    }
    if host != format!("127.0.0.1:{port}") && host != format!("localhost:{port}") {
        return respond(&mut s, "403 Forbidden", "text/plain", b"forbidden", "");
    }
    let (path, query) = target.split_once('?').unwrap_or((target, ""));

    match (method, path) {
        ("GET", "/") => respond(
            &mut s,
            "200 OK",
            "text/html; charset=utf-8",
            PAGE.as_bytes(),
            "Content-Security-Policy: default-src 'self'; script-src 'unsafe-inline'; style-src 'unsafe-inline'\r\n",
        ),
        ("GET", "/favicon.ico") => respond(&mut s, "200 OK", "image/x-icon", include_bytes!("../assets/icon.ico"), "Cache-Control: max-age=86400\r\n"),
        ("GET", "/api/live") => {
            let q = live.lock().unwrap();
            let apps: Vec<Value> = q.apps.iter().map(|a| json!({"app": a.name, "cpu": a.cpu, "gpu": a.gpu})).collect();
            let history: Vec<Value> = q
                .history
                .iter()
                .map(|x| json!([x.ts.round() as i64, round1(x.total()), round1(x.cpu), round1(x.gpu), round1(x.sys), round1(x.mon)]))
                .collect();
            let now = q.history.back().map(|x| {
                json!({"ts": x.ts, "total": x.total(), "cpu": x.cpu, "gpu": x.gpu, "sys": x.sys, "mon": x.mon,
                       "load": x.load, "gpu_raw": x.gpu_raw, "gpu_util": x.gpu_util, "mon_on": x.mon_on})
            });
            drop(q);
            let (rate, currency) = {
                let st = settings.read().unwrap();
                (st.get("rate"), st.currency.clone())
            };
            json_ok(
                &mut s,
                Ok(json!({"now": now, "history": history, "apps": apps, "rate": rate, "currency": currency, "platform": crate::platform::PLATFORM})),
            )
        }
        ("GET", "/api/apps") => {
            let days = query_param(query, "days").and_then(|d| d.parse().ok()).unwrap_or(30);
            json_ok(&mut s, store::open().and_then(|c| store::apps(&c, days)))
        }
        ("GET", "/api/summary") => {
            let st = settings.read().unwrap().clone();
            json_ok(&mut s, store::open().and_then(|c| store::summary(&c, &st)))
        }
        ("GET", "/api/hourly") => json_ok(&mut s, store::open().and_then(|c| store::hourly(&c, query_param(query, "day")))),
        ("GET", "/api/daily") => {
            let days = query_param(query, "days").and_then(|d| d.parse().ok()).unwrap_or(30);
            json_ok(&mut s, store::open().and_then(|c| store::daily(&c, days)))
        }
        ("GET", "/api/monthly") => {
            let st = settings.read().unwrap().clone();
            json_ok(&mut s, store::open().and_then(|c| store::monthly(&c, &st)))
        }
        ("GET", "/api/detect") => {
            let v = crate::detect::suggest(crate::detect::gpu_idle_from(&live));
            json_ok(&mut s, Ok(v))
        }
        ("GET", "/api/settings") => {
            let mut v = settings.read().unwrap().to_json();
            v["autostart"] = json!(crate::platform::autostart_on());
            json_ok(&mut s, Ok(v))
        }
        ("POST", "/api/settings") => {
            if !ctype.starts_with("application/json") || len > 16 * 1024 {
                return respond(&mut s, "400 Bad Request", "application/json", br#"{"error":"bad request"}"#, "");
            }
            let mut body = vec![0u8; len];
            reader.read_exact(&mut body)?;
            let mut parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let autostart = parsed.as_object_mut().and_then(|o| o.remove("autostart"));
            let result = match autostart {
                Some(Value::Bool(_)) | None => store::open().map_err(|e| e.to_string()).and_then(|c| {
                    let mut st = settings.write().unwrap();
                    store::save_settings(&c, &parsed, &mut st).map(|_| st.to_json())
                }),
                Some(_) => Err("autostart must be true or false".to_string()),
            };
            let result = result.map(|mut v| {
                if let Some(Value::Bool(on)) = autostart {
                    if on != crate::platform::autostart_on() {
                        crate::platform::set_autostart(on);
                    }
                }
                v["autostart"] = json!(crate::platform::autostart_on());
                v
            });
            match result {
                Ok(v) => respond(&mut s, "200 OK", "application/json", v.to_string().as_bytes(), ""),
                Err(e) => respond(&mut s, "400 Bad Request", "application/json", json!({"error": e}).to_string().as_bytes(), ""),
            }
        }
        ("GET", "/api/export.csv") => match store::open().and_then(|c| store::export_csv(&c)) {
            Ok(csv) => respond(
                &mut s,
                "200 OK",
                "text/csv",
                csv.as_bytes(),
                "Content-Disposition: attachment; filename=\"power-history.csv\"\r\n",
            ),
            Err(e) => respond(&mut s, "500 Internal Server Error", "text/plain", e.to_string().as_bytes(), ""),
        },
        _ => respond(&mut s, "404 Not Found", "text/plain", b"not found", ""),
    }
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}
