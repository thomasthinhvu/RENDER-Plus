//! Strongly typed settings and render domain models.
//!
//! `Settings` reads the existing `settings/settings.json` of the Python TRender+ losslessly:
//! known keys are typed, every other key is kept in `extra` and written back unchanged.
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

fn t() -> bool {
    true
}
fn f() -> bool {
    false
}
fn d1() -> f32 {
    1.0
}
fn d4() -> u32 {
    4
}
fn d8() -> u32 {
    8
}
fn d10() -> usize {
    10
}
fn d10u64() -> u64 {
    10
}
fn d21() -> u32 {
    21
}
fn d3() -> u32 {
    3
}
fn d95() -> u32 {
    95
}
fn d98() -> u32 {
    98
}
fn d600() -> u32 {
    600
}
fn d83() -> u32 {
    83
}
fn d8790() -> u16 {
    8790
}
fn d8792() -> u16 {
    8792
}
fn d8788() -> u16 {
    8788
}
fn srgb() -> String {
    "srgb".into()
}
fn none() -> String {
    "none".into()
}
fn wip() -> String {
    "WIP (ĐagLàm💪)".into()
}
fn prep() -> String {
    "Prepare".into()
}
fn comp() -> String {
    "Compositing".into()
}

/// Application settings (superset of the `DEFAULT_SETTINGS` keys of TRender+ 2.x).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default = "t")]
    pub auto_next: bool,
    #[serde(default = "f")]
    pub auto_start: bool,
    #[serde(default = "t")]
    pub check_frames: bool,
    #[serde(default = "t")]
    pub check_pixels: bool,
    #[serde(default = "d3")]
    pub max_renders: u32,
    #[serde(default = "t")]
    pub ram_guard: bool,
    #[serde(default = "t")]
    pub vram_guard: bool,
    #[serde(default = "d95")]
    pub reload_ram: u32,
    #[serde(default = "d95")]
    pub reload_vram: u32,
    #[serde(default = "d98")]
    pub kill_ram: u32,
    #[serde(default = "d98")]
    pub kill_vram: u32,
    #[serde(default = "t")]
    pub use_gpu: bool,
    #[serde(default = "f")]
    pub use_nukex: bool,
    #[serde(default = "f")]
    pub proxy_mode: bool,
    #[serde(default = "t")]
    pub use_local_file_cache: bool,
    #[serde(default = "f")]
    pub auto_update_localization: bool,
    #[serde(default)]
    pub nuke_executable: String,
    #[serde(default)]
    pub nuke_executables: Vec<String>,
    #[serde(default)]
    pub openrv_executable: String,
    #[serde(default)]
    pub kitsu_tools_dir: String,
    #[serde(default = "srgb")]
    pub color_space: String,
    #[serde(default)]
    pub lut_path: String,
    #[serde(default)]
    pub exposure: f64,
    #[serde(default = "t")]
    pub kitsu_auto_update: bool,
    #[serde(default = "wip")]
    pub kitsu_prep_status: String,
    #[serde(default = "wip")]
    pub kitsu_comp_status: String,
    #[serde(default = "prep")]
    pub kitsu_prep_task: String,
    #[serde(default = "comp")]
    pub kitsu_comp_task: String,
    #[serde(default = "d600")]
    pub turbo_gpu_power: u32,
    #[serde(default = "d83")]
    pub turbo_thermal_cutoff: u32,
    #[serde(default = "f")]
    pub turbo_enabled: bool,
    #[serde(default)]
    pub local_cache_win: String,
    #[serde(default)]
    pub local_cache_mac: String,
    #[serde(default)]
    pub local_cache_linux: String,
    #[serde(default)]
    pub network_mount_prefixes: String,
    #[serde(default = "d8790")]
    pub farm_port: u16,
    #[serde(default = "d8792")]
    pub farm_slave_port: u16,
    #[serde(default = "d8788")]
    pub web_monitor_port: u16,
    #[serde(default = "t")]
    pub preflight_check: bool,
    #[serde(default = "none")]
    pub after_queue_action: String,
    #[serde(default = "d4")]
    pub default_workers: u32,
    #[serde(default = "d8")]
    pub default_threads: u32,
    #[serde(default = "d21")]
    pub default_ram_gb: u32,
    #[serde(default = "d10")]
    pub default_chunk_size: usize,
    #[serde(default = "f")]
    pub default_slate: bool,
    #[serde(default = "f")]
    pub lut_enabled: bool,
    #[serde(default = "d1")]
    pub lut_strength: f32,
    #[serde(default = "f")]
    pub color_bypass: bool,
    #[serde(default = "f")]
    pub auto_review_mp4: bool,
    #[serde(default = "t")]
    pub kitsu_upload_preview: bool,
    #[serde(default = "d10u64")]
    pub disk_guard_gb: u64,
    #[serde(default = "t")]
    pub skip_on_fail: bool,
    #[serde(default = "d3")]
    pub consecutive_fail_limit: u32,
    #[serde(default = "t")]
    pub clean_output_on_rerender: bool,
    #[serde(default = "s_pattern")]
    pub clean_output_mode: String,
    #[serde(default = "t")]
    pub nas_staging_enabled: bool,
    #[serde(default = "t")]
    pub disk_space_guard: bool,
    #[serde(default = "t")]
    pub auto_heal_bad_frames: bool,
    /// Every key this build does not know yet: preserved verbatim.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

fn s_pattern() -> String { "pattern".into() }
fn s_output() -> String { "left-output".into() }
fn s_workers() -> String { "rtop-workers".into() }
fn s_system() -> String { "rbot-system".into() }
fn s_all() -> String { "all".into() }
fn s_2300() -> String { "23:00".into() }
fn f_37() -> f64 { 37.0 }
fn f_52() -> f64 { 52.0 }

/// Persistent UI & work-in-progress session state (`settings/session.json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionState {
    #[serde(default)]
    pub selected_ids: Vec<String>,
    #[serde(default)]
    pub active_id: Option<String>,
    #[serde(default = "s_output")]
    pub left_tab: String,
    #[serde(default = "s_workers")]
    pub top_tab: String,
    #[serde(default = "s_system")]
    pub bot_tab: String,
    #[serde(default = "s_all")]
    pub frame_filter: String,
    #[serde(default = "f_37")]
    pub left_pct: f64,
    #[serde(default = "f_52")]
    pub right_top_pct: f64,
    #[serde(default)]
    pub always_on_top: bool,
    #[serde(default)]
    pub compact_mode: bool,
    #[serde(default)]
    pub start_at_enabled: bool,
    #[serde(default = "s_2300")]
    pub start_at_time: String,
    #[serde(default)]
    pub batch_scan_roots: Vec<String>,
    #[serde(default)]
    pub win_x: Option<i32>,
    #[serde(default)]
    pub win_y: Option<i32>,
    #[serde(default)]
    pub win_w: Option<u32>,
    #[serde(default)]
    pub win_h: Option<u32>,
    #[serde(default)]
    pub win_max: bool,
}

impl Default for SessionState {
    fn default() -> Self {
        serde_json::from_value(Value::Object(Map::new())).expect("all fields have defaults")
    }
}

impl SessionState {
    pub fn from_json(text: &str) -> Self {
        serde_json::from_str(text).unwrap_or_default()
    }
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".into())
    }
}

impl Default for Settings {
    fn default() -> Self {
        serde_json::from_value(Value::Object(Map::new())).expect("all fields have defaults")
    }
}

impl Settings {
    /// Parse settings JSON text; unknown keys survive a round trip.
    pub fn from_json(text: &str) -> Settings {
        serde_json::from_str(text).unwrap_or_default()
    }
    /// Serialize with every unknown key kept.
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".into())
    }
}

/// Lifecycle of one render (matches the Python `RenderEngine.state`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RenderState {
    Ready,
    Waiting,
    Starting,
    Rendering,
    Paused,
    Finishing,
    Done,
    Failed,
    Stopped,
}

impl RenderState {
    /// True while Nuke processes of this render are alive or queued.
    pub fn is_active(self) -> bool {
        matches!(self, Self::Waiting | Self::Starting | Self::Rendering | Self::Paused | Self::Finishing)
    }
    /// States the Render button may start (finished ones render again).
    pub fn is_startable(self) -> bool {
        matches!(self, Self::Ready | Self::Stopped | Self::Failed | Self::Done)
    }
}

/// A Write node found in a script.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct WriteNode {
    pub name: String,
    pub class: String,
    pub output: String,
    pub file_type: String,
    pub disabled: bool,
    pub first: i64,
    pub last: i64,
}

/// Parsed Nuke script summary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ScriptInfo {
    pub path: String,
    pub first_frame: i64,
    pub last_frame: i64,
    pub fps: f64,
    pub format: String,
    pub writes: Vec<WriteNode>,
    pub reads: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_python() {
        let s = Settings::default();
        assert!(s.auto_next && s.use_local_file_cache && !s.auto_start);
        assert_eq!(s.turbo_gpu_power, 600);
        assert_eq!(s.turbo_thermal_cutoff, 83);
        assert_eq!(s.kitsu_comp_task, "Compositing");
    }

    #[test]
    fn unknown_keys_round_trip() {
        let s = Settings::from_json(r#"{"auto_next":false,"my_future_key":{"a":1},"fresh_after_chunk":"short"}"#);
        assert!(!s.auto_next);
        let back: Value = serde_json::from_str(&s.to_json()).unwrap();
        assert_eq!(back["my_future_key"]["a"], 1);
        assert_eq!(back["fresh_after_chunk"], "short");
    }

    #[test]
    fn state_rules() {
        assert!(RenderState::Done.is_startable());
        assert!(!RenderState::Rendering.is_startable());
        assert!(RenderState::Paused.is_active());
    }
}
