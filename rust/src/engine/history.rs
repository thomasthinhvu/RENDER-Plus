//! Lightweight Render Telemetry History (`settings/history.json`) for empirical ETA & VRAM estimation.
use crate::core::paths::{atomic_write_string, settings_dir};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

const MAX_HISTORY_ENTRIES: usize = 200;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RenderHistoryEntry {
    pub shot: String,
    pub nuke_major: u32,
    pub workers: u32,
    pub peak_vram_gb: f64,
    pub avg_spf: f64,
    pub frames: usize,
    pub recorded_at: String,
    #[serde(default)]
    pub avg_frame_bytes: u64,
    #[serde(default)]
    pub gpu_avg_pct: f32,
    #[serde(default)]
    pub vram_peak_pct: f32,
    #[serde(default)]
    pub bottleneck_tag: String,
}

/// Classify dominant render bottleneck from telemetry samples.
pub fn classify_bottleneck(gpu_avg_pct: f32, vram_peak_pct: f32, is_network_output: bool, avg_spf: f64) -> String {
    if vram_peak_pct >= 88.0 {
        "VRAM-bound".into()
    } else if gpu_avg_pct >= 85.0 {
        "GPU-bound".into()
    } else if is_network_output && gpu_avg_pct < 45.0 && avg_spf > 1.5 {
        "NAS I/O-bound".into()
    } else {
        "Optimal".into()
    }
}

/// Compute average frame size in bytes from recent history entries that recorded it.
pub fn average_frame_bytes(rows: &[RenderHistoryEntry]) -> Option<u64> {
    let valid: Vec<u64> = rows.iter().map(|r| r.avg_frame_bytes).filter(|&b| b > 0).collect();
    if valid.is_empty() {
        None
    } else {
        Some(valid.iter().sum::<u64>() / valid.len() as u64)
    }
}

pub fn history_file() -> PathBuf {
    settings_dir().join("history.json")
}

pub fn load_history() -> Vec<RenderHistoryEntry> {
    fs::read_to_string(history_file())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn record_history_entry(entry: RenderHistoryEntry) {
    let mut rows = load_history();
    rows.push(entry);
    if rows.len() > MAX_HISTORY_ENTRIES {
        let drop_n = rows.len() - MAX_HISTORY_ENTRIES;
        rows.drain(0..drop_n);
    }
    if let Ok(txt) = serde_json::to_string_pretty(&rows) {
        let _ = atomic_write_string(&history_file(), &txt);
    }
}

/// Compute average seconds-per-frame from recent history (fallback `default_spf`).
pub fn average_spf(rows: &[RenderHistoryEntry], default_spf: f64) -> f64 {
    let valid: Vec<f64> = rows.iter().map(|r| r.avg_spf).filter(|v| v.is_finite() && *v > 0.01).collect();
    if valid.is_empty() {
        default_spf.max(0.1)
    } else {
        valid.iter().sum::<f64>() / valid.len() as f64
    }
}

/// Estimate total remaining seconds for pending frames based on empirical SPF.
pub fn estimate_batch_eta_secs(pending_frames: usize, rows: &[RenderHistoryEntry], default_spf: f64) -> f64 {
    (pending_frames as f64) * average_spf(rows, default_spf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimates_eta_from_history() {
        let rows = vec![
            RenderHistoryEntry {
                shot: "SC01_010".into(),
                nuke_major: 13,
                workers: 2,
                peak_vram_gb: 11.2,
                avg_spf: 2.0,
                frames: 50,
                recorded_at: "2026-12-27T00:00:00Z".into(),
                avg_frame_bytes: 20_000_000,
                gpu_avg_pct: 90.0,
                vram_peak_pct: 70.0,
                bottleneck_tag: "GPU-bound".into(),
            },
            RenderHistoryEntry {
                shot: "SC01_020".into(),
                nuke_major: 13,
                workers: 2,
                peak_vram_gb: 12.0,
                avg_spf: 4.0,
                frames: 50,
                recorded_at: "2026-12-27T00:05:00Z".into(),
                avg_frame_bytes: 40_000_000,
                gpu_avg_pct: 30.0,
                vram_peak_pct: 50.0,
                bottleneck_tag: "NAS I/O-bound".into(),
            },
        ];
        assert!((average_spf(&rows, 1.0) - 3.0).abs() < 1e-6);
        assert!((estimate_batch_eta_secs(100, &rows, 1.0) - 300.0).abs() < 1e-6);
        assert!((estimate_batch_eta_secs(10, &[], 1.5) - 15.0).abs() < 1e-6);
        assert_eq!(average_frame_bytes(&rows), Some(30_000_000));
    }

    #[test]
    fn classify_bottleneck_returns_expected_tags() {
        assert_eq!(classify_bottleneck(60.0, 92.0, false, 2.0), "VRAM-bound");
        assert_eq!(classify_bottleneck(89.0, 50.0, false, 2.0), "GPU-bound");
        assert_eq!(classify_bottleneck(25.0, 40.0, true, 3.0), "NAS I/O-bound");
        assert_eq!(classify_bottleneck(60.0, 50.0, false, 0.8), "Optimal");
    }
}
