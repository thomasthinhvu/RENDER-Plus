//! Hardware Turbo Boost (`600 W` GPU Power Limit, `83 °C` thermal failsafe, Ultimate Performance, Smart Plan).
use crate::core::process::run_text;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmartHwPlan {
    pub workers: u32,
    pub threads: u32,
    pub cache_gb: u32,
    pub chunk_size: u32,
    pub heavy_temporal: bool,
    pub reason: String,
}

/// Clamp requested GPU power limit to VBIOS `[min_w, max_w]`.
pub fn clamp_gpu_power_limit(requested_w: u32, min_w: u32, max_w: u32) -> u32 {
    requested_w.clamp(min_w.min(max_w), max_w.max(min_w))
}

/// True when GPU temperature hits or exceeds cutoff (`83 °C` default): trigger PL restore.
pub fn check_thermal_failsafe(temp_c: f32, cutoff_c: u32) -> bool {
    temp_c >= cutoff_c as f32
}

/// Profile `.nk` text & host resources to compute optimal Processes × Threads × Cache × Chunk.
pub fn compute_smart_hw_plan(nk_text: &str, logical_cores: u32, ram_gb: f64, vram_gb: f64) -> SmartHwPlan {
    let heavy = ["NeatVideo", "OFlow", "Kronos", "MotionBlur", "VectorGenerator"]
        .iter()
        .any(|n| nk_text.contains(n));
    let cores = logical_cores.max(4);
    let workers = if heavy || vram_gb < 12.0 {
        2.min((cores / 4).max(1))
    } else {
        (cores / 6).clamp(2, 6)
    };
    let threads = (cores / workers).max(2);
    let cache_gb = ((ram_gb * 0.70) / workers as f64).floor().max(4.0) as u32;
    let chunk_size = if heavy { 16 } else { 12 };
    SmartHwPlan {
        workers,
        threads,
        cache_gb,
        chunk_size,
        heavy_temporal: heavy,
        reason: if heavy {
            "Heavy GPU/temporal nodes detected: staged 2-worker VRAM-safe plan".into()
        } else {
            "Balanced multi-process CPU/VRAM throughput plan".into()
        },
    }
}

/// Apply Hardware Turbo (Ultimate Performance + GPU power limit via `nvidia-smi`) silently.
pub fn activate_turbo(power_w: u32) -> Vec<String> {
    let mut notes = Vec::new();
    #[cfg(windows)]
    {
        // Ultimate Performance GUID
        if run_text("powercfg", &["/setactive", "e9a42b02-d5df-448d-aa00-03f14749eb61"]).is_some() {
            notes.push("Windows Ultimate Performance power plan active".into());
        }
    }
    let clamped = clamp_gpu_power_limit(power_w, 150, 600);
    if run_text("nvidia-smi", &["-pl", &clamped.to_string()]).is_some() {
        notes.push(format!("GPU Power Limit -> {clamped} W"));
    }
    if notes.is_empty() {
        notes.push("Turbo requested (run Silent Admin Helper for elevated GPU PL)".into());
    }
    notes
}

/// Restore GPU Power Limit & balanced power plan on render idle/exit.
pub fn restore_idle(default_power_w: u32) -> Vec<String> {
    let mut notes = Vec::new();
    let _ = run_text("nvidia-smi", &["-pl", &default_power_w.to_string()]);
    #[cfg(windows)]
    {
        let _ = run_text("powercfg", &["/setactive", "381b4222-f694-41f0-9685-ff5bb260df2e"]);
    }
    notes.push(format!("Hardware Turbo restored to idle defaults ({default_power_w} W)"));
    notes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamps_power_and_checks_thermal_cutoff() {
        assert_eq!(clamp_gpu_power_limit(600, 150, 550), 550);
        assert_eq!(clamp_gpu_power_limit(100, 150, 600), 150);
        assert!(check_thermal_failsafe(83.0, 83));
        assert!(!check_thermal_failsafe(82.5, 83));
    }

    #[test]
    fn smart_plan_limits_workers_on_heavy_ofx() {
        let p = compute_smart_hw_plan("NeatVideo { name NV1 }", 32, 128.0, 24.0);
        assert!(p.heavy_temporal && p.workers == 2);
    }
}
