use std::collections::HashMap;
use std::ffi::c_void;
use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
use windows_sys::Win32::System::Performance::{
    PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA, PdhAddEnglishCounterW,
    PdhCollectQueryData, PdhGetFormattedCounterArrayW, PdhOpenQueryW,
};
use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQuerySystemInformation(class: u32, buf: *mut c_void, len: u32, ret: *mut u32) -> i32;
}

#[repr(C)]
struct Spi {
    next: u32,
    threads: u32,
    ws_private: i64,
    hard_faults: u32,
    threads_hw: u32,
    cycle_time: u64,
    create_time: i64,
    user_time: i64,
    kernel_time: i64,
    name_len: u16,
    name_max: u16,
    _pad: u32,
    name_buf: *const u16,
    base_priority: i32,
    _pad2: u32,
    pid: usize,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

pub struct ProcTracker {
    prev: HashMap<(usize, i64), u64>,
    names: HashMap<usize, String>,
    display: HashMap<String, String>,
    buf: Vec<u64>,
}

impl ProcTracker {
    pub fn new() -> Self {
        ProcTracker { prev: HashMap::new(), names: HashMap::new(), display: HashMap::new(), buf: vec![0; 1 << 17] }
    }

    pub fn sample(&mut self) -> super::ProcSample {
        super::ProcSample { per_pid: self.sample_pids(), busy: None, unit_secs: 1e-7 }
    }

    fn sample_pids(&mut self) -> HashMap<usize, u64> {
        let mut out = HashMap::new();
        loop {
            let mut ret = 0u32;
            let bytes = (self.buf.len() * 8) as u32;
            let st = unsafe { NtQuerySystemInformation(5, self.buf.as_mut_ptr().cast(), bytes, &mut ret) };
            if st == 0xC000_0004u32 as i32 {
                self.buf = vec![0; (ret as usize / 8 + 4096).max(self.buf.len() * 2)];
                continue;
            }
            if st != 0 {
                return out;
            }
            break;
        }
        let base = self.buf.as_ptr() as *const u8;
        let mut next_prev = HashMap::with_capacity(self.prev.len());
        let mut off = 0usize;
        loop {
            let p = unsafe { std::ptr::read_unaligned(base.add(off) as *const Spi) };
            if p.pid != 0 {
                let t = (p.user_time + p.kernel_time).max(0) as u64;
                let key = (p.pid, p.create_time);
                if let Some(&old) = self.prev.get(&key) {
                    let d = t.saturating_sub(old);
                    if d > 0 {
                        out.insert(p.pid, d);
                    }
                }
                next_prev.insert(key, t);
                if !self.names.contains_key(&p.pid) || self.prev.get(&key).is_none() {
                    let name = if p.name_buf.is_null() || p.name_len == 0 {
                        "System".to_string()
                    } else {
                        let s = unsafe { std::slice::from_raw_parts(p.name_buf, p.name_len as usize / 2) };
                        String::from_utf16_lossy(s)
                    };
                    self.names.insert(p.pid, name);
                }
            }
            if p.next == 0 {
                break;
            }
            off += p.next as usize;
        }
        let alive: std::collections::HashSet<usize> = next_prev.keys().map(|k| k.0).collect();
        self.names.retain(|pid, _| alive.contains(pid));
        self.prev = next_prev;
        out
    }

    /// Friendly app name for a pid (file description, else exe name), cached per exe.
    pub fn app_name(&mut self, pid: usize) -> String {
        let exe = self.names.get(&pid).cloned().unwrap_or_else(|| "Unknown".into());
        let key = exe.to_ascii_lowercase();
        if let Some(d) = self.display.get(&key) {
            return d.clone();
        }
        let d = describe(pid).unwrap_or_else(|| exe.strip_suffix(".exe").or(exe.strip_suffix(".EXE")).unwrap_or(&exe).to_string());
        let d = match key.as_str() {
            "svchost.exe" => "Windows services".to_string(),
            "system" | "registry" | "memory compression" | "secure system" => format!("Windows ({exe})"),
            _ => d,
        };
        self.display.insert(key, d.clone());
        d
    }
}

fn describe(pid: usize) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid as u32);
        if h.is_null() {
            return None;
        }
        let mut path = vec![0u16; 1024];
        let mut len = path.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, path.as_mut_ptr(), &mut len);
        CloseHandle(h);
        if ok == 0 {
            return None;
        }
        path.truncate(len as usize);
        path.push(0);
        let size = GetFileVersionInfoSizeW(path.as_ptr(), std::ptr::null_mut());
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        if GetFileVersionInfoW(path.as_ptr(), 0, size, data.as_mut_ptr().cast()) == 0 {
            return None;
        }
        let mut tr: *mut c_void = std::ptr::null_mut();
        let mut tr_len = 0u32;
        let (lang, cp) = if VerQueryValueW(data.as_ptr().cast(), wide(r"\VarFileInfo\Translation").as_ptr(), &mut tr, &mut tr_len) != 0
            && tr_len >= 4
        {
            let t = std::slice::from_raw_parts(tr as *const u16, 2);
            (t[0], t[1])
        } else {
            (0x0409, 0x04b0)
        };
        let q = wide(&format!(r"\StringFileInfo\{lang:04x}{cp:04x}\FileDescription"));
        let mut v: *mut c_void = std::ptr::null_mut();
        let mut vlen = 0u32;
        if VerQueryValueW(data.as_ptr().cast(), q.as_ptr(), &mut v, &mut vlen) == 0 || vlen <= 1 {
            return None;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(v as *const u16, vlen as usize));
        let s = s.split('\0').next().unwrap_or("").trim().to_string();
        (!s.is_empty() && s.len() <= 60).then_some(s)
    }
}

pub struct GpuProcs {
    query: PDH_HQUERY,
    counter: PDH_HCOUNTER,
    buf: Vec<PDH_FMT_COUNTERVALUE_ITEM_W>,
}

impl GpuProcs {
    pub fn new() -> Option<Self> {
        unsafe {
            let mut query: PDH_HQUERY = std::ptr::null_mut();
            if PdhOpenQueryW(std::ptr::null(), 0, &mut query) != 0 {
                return None;
            }
            let mut counter: PDH_HCOUNTER = std::ptr::null_mut();
            if PdhAddEnglishCounterW(query, wide(r"\GPU Engine(*)\Utilization Percentage").as_ptr(), 0, &mut counter) != 0 {
                return None;
            }
            PdhCollectQueryData(query);
            Some(GpuProcs { query, counter, buf: Vec::new() })
        }
    }

    /// GPU engine utilization summed per pid.
    pub fn sample(&mut self) -> HashMap<usize, f64> {
        let mut out = HashMap::new();
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return out;
            }
            let item = size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>();
            let (mut size, mut count) = (0u32, 0u32);
            let mut st = PdhGetFormattedCounterArrayW(self.counter, PDH_FMT_DOUBLE, &mut size, &mut count, std::ptr::null_mut());
            if st == PDH_MORE_DATA {
                let need = size as usize / item + 1;
                if self.buf.len() < need {
                    self.buf = vec![Default::default(); need * 2];
                }
                size = (self.buf.len() * item) as u32;
                st = PdhGetFormattedCounterArrayW(self.counter, PDH_FMT_DOUBLE, &mut size, &mut count, self.buf.as_mut_ptr());
            }
            if st != 0 {
                return out;
            }
            for it in &self.buf[..count as usize] {
                if it.FmtValue.CStatus != 0 || it.szName.is_null() {
                    continue;
                }
                let v = it.FmtValue.Anonymous.doubleValue;
                if v <= 0.0 {
                    continue;
                }
                let mut n = 0;
                while *it.szName.add(n) != 0 && n < 256 {
                    n += 1;
                }
                let name = String::from_utf16_lossy(std::slice::from_raw_parts(it.szName, n));
                if let Some(pid) = name.strip_prefix("pid_").and_then(|r| r.split('_').next()).and_then(|p| p.parse::<usize>().ok()) {
                    *out.entry(pid).or_insert(0.0) += v;
                }
            }
        }
        out
    }
}
