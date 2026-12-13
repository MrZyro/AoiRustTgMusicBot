//! System metrics (CPU, RAM, disk, uptime) powered by `sysinfo`.

use std::time::Instant;
use sysinfo::{Disks, System};

#[derive(Debug, Clone)]
pub struct SystemSnapshot {
    pub uptime_secs: u64,
    pub cpu_percent: f32,
    pub ram_used_mb: u64,
    pub ram_total_mb: u64,
    pub ram_percent: f32,
    pub disk_used_gb: f64,
    pub disk_total_gb: f64,
    pub disk_percent: f32,
}

pub fn collect_snapshot(started_at: Instant) -> SystemSnapshot {
    let mut sys = System::new_all();
    sys.refresh_cpu_usage();
    sys.refresh_memory();

    let cpu_percent = sys.global_cpu_usage();
    let ram_total_mb = sys.total_memory() / (1024 * 1024);
    let ram_used_mb = sys.used_memory() / (1024 * 1024);
    let ram_percent = if ram_total_mb > 0 {
        (ram_used_mb as f32 / ram_total_mb as f32) * 100.0
    } else {
        0.0
    };

    let disks = Disks::new_with_refreshed_list();
    let (disk_used, disk_total) = disks.iter().fold((0u64, 0u64), |(u, t), d| {
        let total = d.total_space();
        let avail = d.available_space();
        (u + total.saturating_sub(avail), t + total)
    });
    let gb = 1024.0 * 1024.0 * 1024.0;
    let disk_used_gb = disk_used as f64 / gb;
    let disk_total_gb = disk_total as f64 / gb;
    let disk_percent = if disk_total > 0 {
        (disk_used as f64 / disk_total as f64 * 100.0) as f32
    } else {
        0.0
    };

    SystemSnapshot {
        uptime_secs: started_at.elapsed().as_secs(),
        cpu_percent,
        ram_used_mb,
        ram_total_mb,
        ram_percent,
        disk_used_gb,
        disk_total_gb,
        disk_percent,
    }
}

pub fn format_uptime(secs: u64) -> String {
    let days = secs / 86400;
    let hours = (secs % 86400) / 3600;
    let mins = (secs % 3600) / 60;
    let s = secs % 60;
    if days > 0 {
        format!("{days}d {hours}h {mins}m {s}s")
    } else if hours > 0 {
        format!("{hours}h {mins}m {s}s")
    } else {
        format!("{mins}m {s}s")
    }
}
