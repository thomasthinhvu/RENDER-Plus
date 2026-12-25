//! System telemetry via safe `sysinfo` and a persistent silent `nvidia-smi -l 1` pipe (`CREATE_NO_WINDOW`).
use crate::core::process::{run_text, silent};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use sysinfo::{Disks, Networks, Pid, ProcessRefreshKind, ProcessesToUpdate, System};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct HardwareSnapshot {
    pub cpu_pct: f32,
    pub cpu_ghz: f64,
    pub core_pcts: Vec<f32>,
    pub ram_used_gb: f64,
    pub ram_total_gb: f64,
    pub ram_pct: f32,
    pub gpu_name: String,
    pub gpu_pct: f32,
    pub vram_used_mb: f64,
    pub vram_total_mb: f64,
    pub vram_pct: f32,
    pub gpu_temp_c: f32,
    pub gpu_power_w: f32,
    pub disk_write_mb_s: f64,
    pub disk_read_mb_s: f64,
    pub net_mb_s: f64,
    pub min_disk_free_gb: f64,
}

#[derive(Debug, Clone, Default)]
pub struct GpuMetrics {
    pub gpu_name: String,
    pub gpu_pct: f32,
    pub vram_used_mb: f64,
    pub vram_total_mb: f64,
    pub vram_pct: f32,
    pub gpu_temp_c: f32,
    pub gpu_power_w: f32,
}

fn parse_nvidia_csv_line(line: &str) -> Option<GpuMetrics> {
    let p: Vec<&str> = line.split(',').map(|s| s.trim()).collect();
    if p.len() < 6 {
        return None;
    }
    let vram_used_mb = p[2].parse().unwrap_or(0.0);
    let vram_total_mb = p[3].parse().unwrap_or(0.0);
    let vram_pct = if vram_total_mb > 0.0 {
        ((vram_used_mb / vram_total_mb) * 100.0) as f32
    } else {
        0.0
    };
    Some(GpuMetrics {
        gpu_name: p[0].to_string(),
        gpu_pct: p[1].parse().unwrap_or(0.0),
        vram_used_mb,
        vram_total_mb,
        vram_pct,
        gpu_temp_c: p[4].parse().unwrap_or(0.0),
        gpu_power_w: p[5].parse().unwrap_or(0.0),
    })
}

/// Spawn a single persistent `nvidia-smi -l 1` stream so we never spawn a process every second.
pub fn spawn_gpu_stream(shared: Arc<Mutex<GpuMetrics>>) {
    std::thread::spawn(move || {
        loop {
            let child = silent("nvidia-smi")
                .args([
                    "--query-gpu=name,utilization.gpu,memory.used,memory.total,temperature.gpu,power.draw",
                    "--format=csv,noheader,nounits",
                    "-l",
                    "1",
                ])
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn();
            match child {
                Ok(mut c) => {
                    if let Some(out) = c.stdout.take() {
                        for line in BufReader::new(out).lines().map_while(Result::ok) {
                            if let Some(gm) = parse_nvidia_csv_line(&line) {
                                if let Ok(mut g) = shared.lock() {
                                    *g = gm;
                                }
                            }
                        }
                    }
                    let _ = c.wait();
                }
                Err(_) => return,
            }
            std::thread::sleep(std::time::Duration::from_secs(3));
        }
    });
}

/// Fast non-blocking sample using cached GPU stream & scoped worker PIDs (no `ProcessesToUpdate::All`).
pub fn sample_hardware_fast(
    sys: &mut System,
    nets: &mut Networks,
    disks: &mut Disks,
    gpu_shared: &Arc<Mutex<GpuMetrics>>,
    owned_pids: &[u32],
    elapsed_secs: f64,
) -> (HardwareSnapshot, Vec<(u32, f32, f64)>) {
    sys.refresh_cpu_all();
    sys.refresh_memory();
    nets.refresh(true);
    disks.refresh(true);

    let core_pcts: Vec<f32> = sys.cpus().iter().map(|c| c.cpu_usage()).collect();
    let cpu_ghz = sys.cpus().first().map(|c| c.frequency() as f64 / 1000.0).unwrap_or(0.0);
    let cpu_pct = if core_pcts.is_empty() {
        0.0
    } else {
        core_pcts.iter().sum::<f32>() / core_pcts.len() as f32
    };
    let ram_total_gb = sys.total_memory() as f64 / (1024.0 * 1024.0 * 1024.0);
    let ram_used_gb = sys.used_memory() as f64 / (1024.0 * 1024.0 * 1024.0);
    let ram_pct = if ram_total_gb > 0.0 {
        ((ram_used_gb / ram_total_gb) * 100.0) as f32
    } else {
        0.0
    };

    let dt = elapsed_secs.max(0.25);
    let net_bytes: u64 = nets.values().map(|n| n.received() + n.transmitted()).sum();
    let net_mb_s = (net_bytes as f64 / (1024.0 * 1024.0)) / dt;

    let mut disk_read_b = 0u64;
    let mut disk_write_b = 0u64;
    let mut worker_stats = Vec::new();
    if !owned_pids.is_empty() {
        let pids: Vec<Pid> = owned_pids.iter().map(|&p| Pid::from_u32(p)).collect();
        sys.refresh_processes_specifics(
            ProcessesToUpdate::Some(&pids),
            true,
            ProcessRefreshKind::nothing().with_cpu().with_memory().with_disk_usage(),
        );
        let cores = core_pcts.len().max(1) as f32;
        for &raw_pid in owned_pids {
            if let Some(p) = sys.process(Pid::from_u32(raw_pid)) {
                let du = p.disk_usage();
                disk_read_b = disk_read_b.saturating_add(du.read_bytes);
                disk_write_b = disk_write_b.saturating_add(du.written_bytes);
                let w_cpu = (p.cpu_usage() / cores).clamp(0.0, 100.0);
                let w_ram = p.memory() as f64 / (1024.0 * 1024.0 * 1024.0);
                worker_stats.push((raw_pid, w_cpu, w_ram));
            }
        }
    }

    let min_disk_free_gb = disks
        .list()
        .iter()
        .map(|d| d.available_space() as f64 / (1024.0 * 1024.0 * 1024.0))
        .fold(f64::INFINITY, f64::min);
    let min_disk_free_gb = if min_disk_free_gb.is_finite() { min_disk_free_gb } else { 999.0 };

    let gm = gpu_shared.lock().map(|g| g.clone()).unwrap_or_default();
    let snap = HardwareSnapshot {
        cpu_pct,
        cpu_ghz,
        core_pcts,
        ram_used_gb,
        ram_total_gb,
        ram_pct,
        gpu_name: gm.gpu_name,
        gpu_pct: gm.gpu_pct,
        vram_used_mb: gm.vram_used_mb,
        vram_total_mb: gm.vram_total_mb,
        vram_pct: gm.vram_pct,
        gpu_temp_c: gm.gpu_temp_c,
        gpu_power_w: gm.gpu_power_w,
        disk_write_mb_s: (disk_write_b as f64 / (1024.0 * 1024.0)) / dt,
        disk_read_mb_s: (disk_read_b as f64 / (1024.0 * 1024.0)) / dt,
        net_mb_s,
        min_disk_free_gb,
    };
    (snap, worker_stats)
}

/// Sample CPU, per-core load, RAM, Disk/Network MB/s, and NVIDIA GPU metrics silently (one-shot helper for tests).
pub fn sample_hardware(sys: &mut System, nets: &mut Networks, elapsed_secs: f64) -> HardwareSnapshot {
    let mut disks = Disks::new_with_refreshed_list();
    let gm = Arc::new(Mutex::new(
        run_text(
            "nvidia-smi",
            &[
                "--query-gpu=name,utilization.gpu,memory.used,memory.total,temperature.gpu,power.draw",
                "--format=csv,noheader,nounits",
            ],
        )
        .and_then(|csv| csv.lines().next().and_then(parse_nvidia_csv_line))
        .unwrap_or_default(),
    ));
    sample_hardware_fast(sys, nets, &mut disks, &gm, &[], elapsed_secs).0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_cpu_and_ram_without_panic() {
        let mut sys = System::new_all();
        let mut nets = Networks::new_with_refreshed_list();
        let snap = sample_hardware(&mut sys, &mut nets, 1.0);
        assert!(snap.ram_total_gb > 0.0);
        assert!(!snap.core_pcts.is_empty());
    }
}
