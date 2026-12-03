use std::collections::HashMap;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::*;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
mod windows_procs;
#[cfg(windows)]
pub use windows::*;
#[cfg(windows)]
pub use windows_procs::{GpuProcs, ProcTracker};

/// One power reading. `None` means this part isn't measured on this machine.
#[derive(Default, Clone, Copy)]
pub struct Reading {
    pub cpu_w: Option<f64>,
    pub gpu_w: Option<f64>,
    /// Whole-machine power, measured (Apple Silicon). When set, CPU and GPU are part of it.
    pub total_w: Option<f64>,
    pub gpu_util: Option<f64>,
}

#[derive(Default, Debug)]
pub struct Hardware {
    pub cpu: String,
    pub cores: u32,
    pub gpus: Vec<String>,
    pub laptop: bool,
    pub monitors: Vec<Monitor>,
}

#[derive(Debug)]
pub struct Monitor {
    pub diag_in: f64,
    pub internal: bool,
}

/// CPU time used per pid since the last sample.
pub struct ProcSample {
    pub per_pid: HashMap<usize, u64>,
    /// Total busy CPU time across the machine in the same unit, if known.
    pub busy: Option<u64>,
    /// Seconds per unit of `per_pid` values.
    pub unit_secs: f64,
}

pub fn command(program: &str) -> std::process::Command {
    #[allow(unused_mut)]
    let mut c = std::process::Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    c
}
