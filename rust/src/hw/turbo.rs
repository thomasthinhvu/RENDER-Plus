//! Hardware Turbo Boost (`600 W` GPU Power Limit, `83 °C` thermal failsafe, Ultimate Performance, Smart Plan).
use crate::core::process::run_text;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScriptProfileTier {
    LightFastPath,
    Balanced,
    HeavyGpu,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScriptProfile {
    pub tier: ScriptProfileTier,
    pub gpu_nodes: usize,
    pub heavy_ai_ofx: bool,
    pub is_4k_plus: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmartHwPlan {
    pub tier: ScriptProfileTier,
    pub workers: u32,
    pub threads: u32,
    pub cache_gb: u32,
    pub chunk_size: u32,
    pub heavy_temporal: bool,
    pub gpu_nodes: usize,
    pub is_4k_plus: bool,
    pub flush_gpu_per_frame: bool,
    pub ramp_ms: u64,
    pub reason: String,
}

/// Detect CUDA / VRAM / Blink out-of-memory error strings from Nuke worker stderr/stdout.
pub fn is_cuda_oom_error(reason: &str) -> bool {
    let lower = reason.to_ascii_lowercase();
    lower.contains("out of memory")
        || lower.contains("cuda error")
        || lower.contains("cuda_error")
        || lower.contains("vram")
        || lower.contains("cudnn")
        || (lower.contains("blink") && lower.contains("memory"))
}

/// Fast single-pass scan of `.nk` text to classify GPU/VRAM demand and resolution.
pub fn profile_nk_script(nk_text: &str) -> ScriptProfile {
    const HEAVY_AI_OFX: &[&str] = &[
        "NeatVideo",
        "OFlow",
        "Kronos",
        "MotionBlur",
        "VectorGenerator",
        "CopyCat",
        "Inference",
        "GenFill",
    ];
    const GPU_NODES: &[&str] = &[
        "useGPUIfAvailable",
        "LensDistortion",
        "ZDefocus",
        "VectorBlur",
        "Convolve",
        "BlinkScript",
        "OpticalFlares",
        "GenFill",
        "CopyCat",
        "Inference",
        "SmartVector",
        "OFlow",
        "Kronos",
        "MotionBlur",
        "NeatVideo",
        "Denoise",
    ];

    let mut gpu_nodes = 0usize;
    let mut heavy_ai_ofx = false;
    let mut is_4k_plus = false;

    for line in nk_text.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        if t.starts_with("useGPUIfAvailable") {
            gpu_nodes += 1;
            continue;
        }
        if !is_4k_plus && (t.starts_with("format ") || t.starts_with("full_size_format ")) {
            if let Some(w_tok) = t.split_whitespace().nth(1) {
                let w_str = w_tok.trim_start_matches('"');
                if let Ok(w) = w_str.parse::<u32>() {
                    if w >= 3000 {
                        is_4k_plus = true;
                    }
                }
            }
        }
        if let Some((class_tok, _)) = t.split_once('{') {
            let cls = class_tok.trim();
            if HEAVY_AI_OFX.iter().any(|n| cls.contains(n)) {
                heavy_ai_ofx = true;
            }
            if GPU_NODES.iter().any(|n| cls.contains(n)) || cls.starts_with("Deep") {
                gpu_nodes += 1;
            }
        }
    }

    let tier = if heavy_ai_ofx || gpu_nodes >= 6 || (gpu_nodes >= 3 && is_4k_plus) {
        ScriptProfileTier::HeavyGpu
    } else if gpu_nodes <= 2 && !is_4k_plus {
        ScriptProfileTier::LightFastPath
    } else {
        ScriptProfileTier::Balanced
    };

    ScriptProfile {
        tier,
        gpu_nodes,
        heavy_ai_ofx,
        is_4k_plus,
    }
}

/// Clamp requested GPU power limit to VBIOS `[min_w, max_w]`.
pub fn clamp_gpu_power_limit(requested_w: u32, min_w: u32, max_w: u32) -> u32 {
    requested_w.clamp(min_w.min(max_w), max_w.max(min_w))
}

/// True when GPU temperature hits or exceeds cutoff (`83 °C` default): trigger PL restore.
pub fn check_thermal_failsafe(temp_c: f32, cutoff_c: u32) -> bool {
    temp_c >= cutoff_c as f32
}

/// Adaptive planner balancing VRAM safety (Heavy GPU) and multi-process throughput (Light Fast-Path).
#[allow(clippy::too_many_arguments)]
pub fn compute_smart_hw_plan_adaptive(
    nk_text: &str,
    logical_cores: u32,
    ram_gb: f64,
    vram_gb: f64,
    base_workers: u32,
    base_threads: u32,
    base_chunk: u32,
    remaining_frames: usize,
) -> SmartHwPlan {
    let profile = profile_nk_script(nk_text);
    let cores = logical_cores.max(4);
    let eff_vram = if vram_gb > 1.0 { vram_gb } else { 16.0 };
    let eff_ram = if ram_gb > 2.0 { ram_gb } else { 32.0 };
    let frame_cap = if remaining_frames > 0 {
        ((remaining_frames + 1) / 2).max(1) as u32
    } else {
        8
    };

    match profile.tier {
        ScriptProfileTier::HeavyGpu => {
            let est_vram_per_worker = if profile.heavy_ai_ofx || profile.is_4k_plus {
                8.5
            } else {
                6.5
            };
            let vram_cap = ((eff_vram * 0.72) / est_vram_per_worker).floor() as u32;
            let workers = vram_cap.clamp(1, 2).min((cores / 4).max(1)).min(frame_cap);
            let threads = (cores / workers).clamp(4, 16);
            let cache_gb = ((eff_ram * 0.65) / workers as f64).floor().max(4.0) as u32;
            let chunk_size = 8.min(base_chunk.max(1));
            SmartHwPlan {
                tier: ScriptProfileTier::HeavyGpu,
                workers,
                threads,
                cache_gb,
                chunk_size,
                heavy_temporal: profile.heavy_ai_ofx,
                gpu_nodes: profile.gpu_nodes,
                is_4k_plus: profile.is_4k_plus,
                flush_gpu_per_frame: true,
                ramp_ms: 450,
                reason: format!(
                    "Heavy GPU ({} node(s){}) -> {} worker(s) x {} threads, per-frame GPU flush ON",
                    profile.gpu_nodes,
                    if profile.is_4k_plus { ", 4K+" } else { "" },
                    workers,
                    threads
                ),
            }
        }
        ScriptProfileTier::LightFastPath => {
            let max_by_cpu = (cores / 4).clamp(2, 8);
            let max_by_ram = (eff_ram / 10.0).floor().clamp(2.0, 8.0) as u32;
            let boosted = max_by_cpu.min(max_by_ram).min(frame_cap);
            let workers = base_workers.max(boosted).clamp(1, 8).min(frame_cap);
            let threads = (cores / workers).clamp(2, 8);
            let cache_gb = ((eff_ram * 0.70) / workers as f64).floor().max(4.0) as u32;
            let chunk_size = 5.min(base_chunk.max(1));
            SmartHwPlan {
                tier: ScriptProfileTier::LightFastPath,
                workers,
                threads,
                cache_gb,
                chunk_size,
                heavy_temporal: false,
                gpu_nodes: profile.gpu_nodes,
                is_4k_plus: false,
                flush_gpu_per_frame: false,
                ramp_ms: 50,
                reason: format!(
                    "Light Fast-Path ({} GPU node(s)) -> {} worker(s) x {} threads, chunk {}",
                    profile.gpu_nodes, workers, threads, chunk_size
                ),
            }
        }
        ScriptProfileTier::Balanced => {
            let workers = base_workers.clamp(1, 8).min(frame_cap);
            let threads = base_threads.max(2).min(cores);
            let cache_gb = ((eff_ram * 0.70) / workers as f64).floor().max(4.0) as u32;
            let chunk_size = base_chunk.max(1);
            SmartHwPlan {
                tier: ScriptProfileTier::Balanced,
                workers,
                threads,
                cache_gb,
                chunk_size,
                heavy_temporal: false,
                gpu_nodes: profile.gpu_nodes,
                is_4k_plus: profile.is_4k_plus,
                flush_gpu_per_frame: false,
                ramp_ms: 250,
                reason: format!(
                    "Balanced ({} GPU node(s)) -> {} worker(s) x {} threads, live VRAM guard active",
                    profile.gpu_nodes, workers, threads
                ),
            }
        }
    }
}

/// Profile `.nk` text & host resources to compute optimal Processes × Threads × Cache × Chunk.
pub fn compute_smart_hw_plan(nk_text: &str, logical_cores: u32, ram_gb: f64, vram_gb: f64) -> SmartHwPlan {
    compute_smart_hw_plan_adaptive(nk_text, logical_cores, ram_gb, vram_gb, 4, 8, 12, 0)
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
        assert_eq!(p.tier, ScriptProfileTier::HeavyGpu);
        assert!(p.flush_gpu_per_frame);
    }

    #[test]
    fn smart_plan_caps_heavy_gpu_node_count_and_boosts_light() {
        let mut heavy_nk = String::new();
        for i in 0..11 {
            heavy_nk.push_str(&format!("LensDistortion {{\n name LD{i}\n useGPUIfAvailable true\n}}\n"));
        }
        let ph = compute_smart_hw_plan_adaptive(&heavy_nk, 32, 128.0, 24.0, 4, 8, 10, 40);
        assert_eq!(ph.tier, ScriptProfileTier::HeavyGpu);
        assert_eq!(ph.workers, 2);
        assert_eq!(ph.threads, 16);
        assert!(ph.flush_gpu_per_frame);

        let light_nk = "Read { name R1 }\nGrade { name G1 }\nWrite { name W1 }\n";
        let pl = compute_smart_hw_plan_adaptive(light_nk, 32, 128.0, 24.0, 4, 8, 10, 40);
        assert_eq!(pl.tier, ScriptProfileTier::LightFastPath);
        assert_eq!(pl.workers, 8);
        assert_eq!(pl.chunk_size, 5);
        assert!(!pl.flush_gpu_per_frame);
        assert_eq!(pl.ramp_ms, 50);
    }

    #[test]
    fn detects_cuda_oom_error_patterns() {
        assert!(is_cuda_oom_error("CUDA_ERROR_OUT_OF_MEMORY: out of memory"));
        assert!(is_cuda_oom_error("Blink kernel failed: insufficient memory"));
        assert!(!is_cuda_oom_error("Read1: file not found"));
    }
}
