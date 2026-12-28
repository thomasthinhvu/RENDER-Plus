//! Authenticated Localhost HTTP Bridge for PersonalAgent (`127.0.0.1:0` ephemeral port).
//!
//! Security & Reliability Guarantees:
//! - Loopback-only (`127.0.0.1`) ephemeral port (`port=0` default, or `JKRENDER_BRIDGE_PORT`).
//! - Constant-time `X-Agent-Token` verification on every request against `PERSONAL_AGENT_HOME/bridge.token`.
//! - Typed read/write routes only; zero arbitrary `exec`/`shell` endpoints (`404` for unknown routes).
//! - All write routes default `dry_run=true`, return `{ok, dry_run, actions[], risk_tier, state_hash, backup_path, details}`,
//!   abort with HTTP `409` on `state_hash` drift, and back up `queue.json` -> `queue.json.bak`.
//! - Bounded concurrency (`Semaphore(16)`), `5s` socket I/O timeout, and 1 MiB body limit.
use crate::core::models::{RenderState, Settings};
use crate::core::paths::{
    app_root, atomic_write_string, queue_file, resolve_nuke_exe_for_script, settings_file,
};
use crate::engine::frame_spec::parse_frames;
use crate::engine::history::{estimate_batch_eta_secs, load_history};
use crate::engine::nk_parser::parse_nk_file;
use crate::engine::preflight::{patch_write_file_in_nk, validate_nk_script};
use crate::engine::scheduler::{RenderJobState, RenderManager};
use crate::hw::live_nuke::{detect_os_nuke_sessions, probe_tier1_bridges};
use crate::hw::telemetry::HardwareSnapshot;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream as TokioTcpStream};
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;
use uuid::Uuid;

const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_BODY_BYTES: usize = 1024 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_CONCURRENT_CONNS: usize = 16;
const IDEMPOTENCY_TTL: Duration = Duration::from_secs(60);

/// Pure backpressure recommendation for PersonalAgent routing decisions.
pub fn compute_recommended_action(
    vram_pct: f32,
    ram_pct: f32,
    gpu_pct: f32,
    running_cnt: usize,
    eff_max_renders: usize,
) -> &'static str {
    if vram_pct >= 90.0 || ram_pct >= 92.0 || (gpu_pct >= 98.0 && running_cnt >= 1) {
        "defer"
    } else if running_cnt >= eff_max_renders.max(1) {
        "queue"
    } else {
        "accept"
    }
}

fn check_idempotency(
    cache: &Mutex<HashMap<String, (Instant, (u16, Value))>>,
    payload: &Value,
) -> Option<(u16, Value)> {
    let rid = payload
        .get("request_id")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .unwrap_or("");
    if rid.is_empty() {
        return None;
    }
    let mut map = cache.lock().ok()?;
    map.retain(|_, (ts, _)| ts.elapsed() < IDEMPOTENCY_TTL);
    map.get(rid).map(|(_, resp)| resp.clone())
}

fn store_idempotency(
    cache: &Mutex<HashMap<String, (Instant, (u16, Value))>>,
    payload: &Value,
    resp: &(u16, Value),
) {
    let rid = payload
        .get("request_id")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .unwrap_or("");
    if rid.is_empty() || resp.0 >= 500 {
        return;
    }
    if let Ok(mut map) = cache.lock() {
        map.insert(rid.to_string(), (Instant::now(), resp.clone()));
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BridgeInstanceInfo {
    pub instance_id: String,
    pub app: String,
    pub version: String,
    pub pid: u32,
    pub port: u16,
    pub host: String,
    pub script_path: String,
    pub focused_at: String,
    pub meta: Value,
}

pub struct AgentBridgeContext {
    pub manager: Arc<RenderManager>,
    pub settings: Arc<Mutex<Settings>>,
    pub latest_hw: Arc<Mutex<HardwareSnapshot>>,
    pub on_queue_changed: Arc<dyn Fn() + Send + Sync>,
    pub on_submit_job: Arc<dyn Fn(String) + Send + Sync>,
    pub agent_home: PathBuf,
    pub token_override: Option<String>,
    pub idempotency_cache: Mutex<HashMap<String, (Instant, (u16, Value))>>,
}

/// Resolve `PERSONAL_AGENT_HOME` (fallback `~/.personal-agent`).
pub fn resolve_agent_home() -> PathBuf {
    if let Ok(env_home) = std::env::var("PERSONAL_AGENT_HOME") {
        let t = env_home.trim();
        if !t.is_empty() {
            return PathBuf::from(t);
        }
    }
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".personal-agent")
}

/// Load bridge token from `AGENT_BRIDGE_TOKEN` or `PERSONAL_AGENT_HOME/bridge.token`.
pub fn load_bridge_token(agent_home: &Path) -> String {
    if let Ok(env_tok) = std::env::var("AGENT_BRIDGE_TOKEN") {
        let t = env_tok.trim();
        if !t.is_empty() {
            return t.to_string();
        }
    }
    fs::read_to_string(agent_home.join("bridge.token"))
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

/// Safe constant-time byte comparison (no `unsafe`).
pub fn constant_time_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.is_empty() || ab.len() != bb.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Resolve PersonalAgent gateway URL from env -> `desktop_settings.json` -> default `http://127.0.0.1:8765`.
pub fn resolve_personal_agent_url(agent_home: &Path) -> String {
    if let Ok(env_url) = std::env::var("PERSONAL_AGENT_URL") {
        let t = env_url.trim().trim_end_matches('/');
        if !t.is_empty() {
            return t.to_string();
        }
    }
    let ds_path = agent_home.join("desktop_settings.json");
    if let Ok(raw) = fs::read_to_string(ds_path) {
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            let mode = v.get("mode").and_then(|x| x.as_str()).unwrap_or("standalone");
            if mode == "remote_worker" {
                if let Some(remote) = v.get("remote_brain_url").and_then(|x| x.as_str()) {
                    let t = remote.trim().trim_end_matches('/');
                    if !t.is_empty() {
                        return t.to_string();
                    }
                }
            }
            let raw_host = v.get("bind_host").and_then(|x| x.as_str()).unwrap_or("127.0.0.1");
            let host = if raw_host == "0.0.0.0" || raw_host.trim().is_empty() {
                "127.0.0.1"
            } else {
                raw_host.trim()
            };
            let port = v.get("port").and_then(|x| x.as_u64()).unwrap_or(8765);
            return format!("http://{host}:{port}");
        }
    }
    "http://127.0.0.1:8765".to_string()
}

/// Compute a deterministic 16-hex SHA-256 hash of the current render queue state (TOCTOU drift guard).
pub fn compute_queue_state_hash(mgr: &RenderManager) -> String {
    let mut rows = Vec::new();
    if let Ok(list) = mgr.jobs.lock() {
        for j in list.iter() {
            rows.push(format!(
                "{}|{}|{}|{:?}|{}|{}|{}|{}",
                j.id, j.number, j.name, j.state, j.frames_done, j.frames_total, j.nuke_exe, j.range_text
            ));
        }
    }
    rows.sort();
    let mut hasher = Sha256::new();
    hasher.update(rows.join("\n").as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(16);
    for b in &digest[..8] {
        hex.push_str(&format!("{b:02x}"));
    }
    hex
}

/// Back up `settings/queue.json` to `settings/queue.json.bak` before any mutating write.
pub fn backup_queue_file() -> Option<String> {
    let q = queue_file();
    if !q.is_file() {
        return None;
    }
    let bak = q.with_extension("json.bak");
    if fs::copy(&q, &bak).is_ok() {
        Some(bak.to_string_lossy().replace('\\', "/"))
    } else {
        None
    }
}

/// Remove stale `jkrender` entries from `instances.json` whose local TCP port no longer accepts connections.
pub fn prune_stale_jkrender_instances(map: &mut serde_json::Map<String, Value>) {
    let stale_keys: Vec<String> = map
        .iter()
        .filter_map(|(k, v)| {
            let app = v.get("app").and_then(|x| x.as_str()).unwrap_or("");
            if !app.eq_ignore_ascii_case("jkrender") {
                return None;
            }
            let port = v.get("port").and_then(|x| x.as_u64()).unwrap_or(0) as u16;
            if port == 0 {
                return Some(k.clone());
            }
            let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
            if TcpStream::connect_timeout(&addr, Duration::from_millis(25)).is_ok() {
                None
            } else {
                Some(k.clone())
            }
        })
        .collect();
    for k in stale_keys {
        map.remove(&k);
    }
}

pub fn register_instance_to_disk(agent_home: &Path, info: &BridgeInstanceInfo) -> Result<(), String> {
    let _ = fs::create_dir_all(agent_home);
    let path = agent_home.join("instances.json");
    let mut map = fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    prune_stale_jkrender_instances(&mut map);
    let val = serde_json::to_value(info).map_err(|e| e.to_string())?;
    map.insert(info.instance_id.clone(), val);
    let txt = serde_json::to_string_pretty(&Value::Object(map)).map_err(|e| e.to_string())?;
    atomic_write_string(&path, &txt).map_err(|e| e.to_string())
}

pub fn unregister_instance_from_disk(agent_home: &Path, instance_id: &str) {
    let path = agent_home.join("instances.json");
    let Ok(raw) = fs::read_to_string(&path) else {
        return;
    };
    let Ok(Value::Object(mut map)) = serde_json::from_str::<Value>(&raw) else {
        return;
    };
    if map.remove(instance_id).is_some() {
        if let Ok(txt) = serde_json::to_string_pretty(&Value::Object(map)) {
            let _ = atomic_write_string(&path, &txt);
        }
    }
}

pub async fn notify_agent_register(agent_url: &str, token: &str, info: &BridgeInstanceInfo) {
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_millis(600))
        .build()
    else {
        return;
    };
    let url = format!("{}/api/instances/register", agent_url.trim_end_matches('/'));
    let mut req = client.post(url).json(info);
    if !token.is_empty() {
        req = req.header("X-Agent-Token", token);
    }
    let _ = req.send().await;
}

pub async fn notify_agent_unregister(agent_url: &str, token: &str, instance_id: &str) {
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_millis(600))
        .build()
    else {
        return;
    };
    let url = format!("{}/api/instances/unregister", agent_url.trim_end_matches('/'));
    let mut req = client.post(url).json(&json!({ "instance_id": instance_id }));
    if !token.is_empty() {
        req = req.header("X-Agent-Token", token);
    }
    let _ = req.send().await;
}

fn collect_nuke_exes(settings: &Settings) -> Vec<String> {
    let mut out = Vec::new();
    let mut push_unique = |raw: &str| {
        let p = raw.trim().replace('\\', "/");
        if !p.is_empty() && !out.iter().any(|x: &String| x.eq_ignore_ascii_case(&p)) {
            out.push(p);
        }
    };
    push_unique(&settings.nuke_executable);
    for s in &settings.nuke_executables {
        push_unique(s);
    }
    if let Some(arr) = settings.extra.get("nuke_executables").and_then(|v| v.as_array()) {
        for v in arr {
            if let Some(s) = v.as_str() {
                push_unique(s);
            }
        }
    }
    out
}

fn map_async_status(st: RenderState) -> &'static str {
    match st {
        RenderState::Ready | RenderState::Waiting => "queued",
        RenderState::Starting | RenderState::Rendering | RenderState::Finishing | RenderState::Paused => "running",
        RenderState::Done => "completed",
        RenderState::Failed => "failed",
        RenderState::Stopped => "cancelled",
    }
}

fn parse_query_map(query: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        out.insert(percent_decode(k), percent_decode(v));
    }
    out
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    out.push(val);
                    i += 3;
                } else {
                    out.push(bytes[i]);
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

fn state_drift_response(expected: &str, current: &str) -> (u16, Value) {
    (
        409,
        json!({
            "ok": false,
            "aborted": true,
            "error": format!("State drift detected (expected={expected}, current={current}). Re-run dry_run=true first."),
            "state_hash": current,
        }),
    )
}

fn check_state_hash(payload: &Value, current: &str) -> Option<(u16, Value)> {
    let expected = payload
        .get("state_hash")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .unwrap_or("");
    if !expected.is_empty() && expected != current {
        Some(state_drift_response(expected, current))
    } else {
        None
    }
}

fn build_job_status_json(j: &RenderJobState, state_hash: &str) -> Value {
    let progress = if j.frames_total > 0 {
        ((j.frames_done as f64 / j.frames_total as f64) * 1000.0).round() / 10.0
    } else {
        0.0
    };
    let tail_start = j.logs.len().saturating_sub(25);
    let log_tail = j.logs[tail_start..].join("\n");
    json!({
        "ok": true,
        "job_id": j.id,
        "name": j.name,
        "script": j.script,
        "app": "jkrender",
        "status": map_async_status(j.state),
        "raw_state": j.state,
        "progress": progress,
        "frames_done": j.frames_done,
        "frames_total": j.frames_total,
        "range_text": j.range_text,
        "nuke_exe": j.nuke_exe,
        "is_movie": j.is_movie(),
        "message": if !j.error.is_empty() { j.error.clone() } else { format!("{:?} ({}/{})", j.state, j.frames_done, j.frames_total) },
        "error": j.error,
        "workers": j.workers.iter().map(|w| json!({
            "wid": w.wid, "state": w.state, "cpu_pct": w.cpu_pct, "ram_gb": w.ram_gb,
            "gpu_pct": w.gpu_pct, "vram_gb": w.vram_gb, "frames_done": w.frames_done,
        })).collect::<Vec<_>>(),
        "chunks": j.chunks.iter().map(|c| json!({
            "label": c.label, "range_text": c.range_text, "state": c.state,
            "done_count": c.done_count, "total": c.frames.len(),
        })).collect::<Vec<_>>(),
        "log_tail": log_tail,
        "state_hash": state_hash,
    })
}

fn create_job_from_script_sync(
    ctx: &AgentBridgeContext,
    script_path: &str,
    name_override: Option<&str>,
    range_override: Option<&str>,
    use_nukex_opt: Option<bool>,
    use_gpu_opt: Option<bool>,
) -> Result<RenderJobState, String> {
    let p = Path::new(script_path);
    if !p.is_file() {
        return Err(format!("Script file not found: {script_path}"));
    }
    let parsed = parse_nk_file(p, false)?;
    let cfg_s = ctx.settings.lock().map_err(|e| e.to_string())?.clone();
    let range_text = range_override
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| format!("{}-{}", parsed.first_frame, parsed.last_frame));
    let frames = parse_frames(&range_text);
    let first = *frames.first().unwrap_or(&parsed.first_frame);
    let last = *frames.last().unwrap_or(&parsed.last_frame);
    let name = name_override
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| {
            p.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("shot")
                .to_string()
        });
    let configured = collect_nuke_exes(&cfg_s);
    let res = resolve_nuke_exe_for_script(p, &configured, &cfg_s.nuke_executable);
    let nuke_exe = if !res.exe.is_empty() {
        res.exe
    } else {
        cfg_s.nuke_executable.clone()
    };
    let mut init_logs = vec!["Added via PersonalAgent bridge".to_string()];
    if !res.note.is_empty() {
        init_logs.push(res.note);
    }

    let snap_dir = settings_file()
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("snapshots");
    let _ = fs::create_dir_all(&snap_dir);
    let id = Uuid::new_v4().to_string();
    let snap = snap_dir.join(format!("snapshot_{id}.nk"));
    let _ = fs::copy(p, &snap);

    let mut job = RenderJobState {
        id: id.clone(),
        number: 1,
        name,
        script: script_path.replace('\\', "/"),
        snapshot: snap.to_string_lossy().replace('\\', "/"),
        nuke_exe,
        range_text,
        first,
        last,
        slate: false,
        use_nukex: use_nukex_opt.unwrap_or(cfg_s.use_nukex),
        use_gpu: use_gpu_opt.unwrap_or(cfg_s.use_gpu),
        proxy_mode: cfg_s.proxy_mode,
        use_local_file_cache: cfg_s.use_local_file_cache,
        auto_update_localization: cfg_s.auto_update_localization,
        workers_target: cfg_s.default_workers.max(1),
        threads: cfg_s.default_threads.max(1),
        ram_gb: cfg_s.default_ram_gb.max(1),
        chunk_size: cfg_s.default_chunk_size.max(1),
        state: RenderState::Ready,
        picked: false,
        depends_on: None,
        outputs: parsed.writes.into_iter().map(|w| (w.name, w.output)).collect(),
        frames_done: 0,
        frames_total: 0,
        frames: BTreeMap::new(),
        chunks: Vec::new(),
        workers: Vec::new(),
        logs: init_logs,
        script_mtime: 0,
        started_at: None,
        ended_at: None,
        format_info: parsed.format,
        fps: parsed.fps,
        error: String::new(),
        bottleneck_tag: String::new(),
    };
    RenderManager::init_frames_and_chunks(&mut job);
    let mut jobs = ctx.manager.jobs.lock().map_err(|e| e.to_string())?;
    job.number = jobs.len() + 1;
    jobs.push(job.clone());
    drop(jobs);
    ctx.manager.save_queue();
    Ok(job)
}

async fn handle_request(
    ctx: Arc<AgentBridgeContext>,
    method: &str,
    path: &str,
    query: &str,
    body_bytes: &[u8],
) -> (u16, Value) {
    let qmap = parse_query_map(query);
    let payload: Value = if body_bytes.is_empty() {
        json!({})
    } else {
        match serde_json::from_slice::<Value>(body_bytes) {
            Ok(v) => v,
            Err(e) => {
                return (
                    400,
                    json!({ "ok": false, "error": format!("Invalid JSON payload: {e}") }),
                );
            }
        }
    };

    match (method, path) {
        ("GET", "/capabilities") => (
            200,
            json!({
                "ok": true,
                "app": "jkrender",
                "app_name": "RENDER+",
                "version": env!("CARGO_PKG_VERSION"),
                "protocol_version": "2.0",
                "features": ["dry_run", "state_hash", "backup", "idempotency_request_id", "backpressure_hint", "async_jobs"],
                "endpoints": [
                    { "method": "GET", "path": "/health", "risk_tier": 0 },
                    { "method": "GET", "path": "/capabilities", "risk_tier": 0 },
                    { "method": "GET", "path": "/status", "risk_tier": 0 },
                    { "method": "GET", "path": "/jobs", "risk_tier": 0 },
                    { "method": "GET", "path": "/jobs/status", "risk_tier": 0 },
                    { "method": "GET", "path": "/jobs/log_tail", "risk_tier": 0 },
                    { "method": "POST", "path": "/preflight", "risk_tier": 0 },
                    { "method": "GET", "path": "/live_nuke", "risk_tier": 0 },
                    { "method": "POST", "path": "/jobs/add", "risk_tier": 1 },
                    { "method": "POST", "path": "/jobs/pause", "risk_tier": 1 },
                    { "method": "POST", "path": "/jobs/cancel", "risk_tier": 1 },
                    { "method": "POST", "path": "/jobs/submit", "risk_tier": 2 },
                    { "method": "POST", "path": "/jobs/remove", "risk_tier": 2 },
                    { "method": "POST", "path": "/jobs/autofix_write", "risk_tier": 2 }
                ],
                "limits": { "max_concurrent_conns": MAX_CONCURRENT_CONNS, "max_body_bytes": MAX_BODY_BYTES, "idempotency_ttl_secs": 60 },
            }),
        ),
        ("GET", "/health") => (
            200,
            json!({
                "ok": true,
                "app": "jkrender",
                "app_name": "RENDER+",
                "version": env!("CARGO_PKG_VERSION"),
                "state_hash": compute_queue_state_hash(&ctx.manager),
            }),
        ),
        ("GET", "/status") => {
            let hw = ctx.latest_hw.lock().map(|h| h.clone()).unwrap_or_default();
            let cfg_max_r = ctx.settings.lock().map(|s| s.max_renders.max(1) as usize).unwrap_or(2);
            let ser_single = ctx.manager.serialize_single.load(Ordering::Relaxed);
            let eff_max_r = if ser_single { 1 } else { cfg_max_r };
            let (mut total, mut ready, mut waiting, mut rendering, mut paused, mut done, mut failed, mut stopped) =
                (0usize, 0, 0, 0, 0, 0, 0, 0);
            let mut pending_frames = 0usize;
            if let Ok(jobs) = ctx.manager.jobs.lock() {
                total = jobs.len();
                for j in jobs.iter() {
                    match j.state {
                        RenderState::Ready => {
                            ready += 1;
                            pending_frames += j.frames_total.saturating_sub(j.frames_done);
                        }
                        RenderState::Waiting => {
                            waiting += 1;
                            pending_frames += j.frames_total.saturating_sub(j.frames_done);
                        }
                        RenderState::Starting | RenderState::Rendering | RenderState::Finishing => {
                            rendering += 1;
                            pending_frames += j.frames_total.saturating_sub(j.frames_done);
                        }
                        RenderState::Paused => {
                            paused += 1;
                            pending_frames += j.frames_total.saturating_sub(j.frames_done);
                        }
                        RenderState::Done => done += 1,
                        RenderState::Failed => failed += 1,
                        RenderState::Stopped => stopped += 1,
                    }
                }
            }
            let recommended = compute_recommended_action(hw.vram_pct, hw.ram_pct, hw.gpu_pct, rendering + paused, eff_max_r);
            let eta_secs = estimate_batch_eta_secs(pending_frames, &load_history(), 2.0).round() as u64;
            (
                200,
                json!({
                    "ok": true,
                    "app": "jkrender",
                    "app_name": "RENDER+",
                    "version": env!("CARGO_PKG_VERSION"),
                    "state_hash": compute_queue_state_hash(&ctx.manager),
                    "serialize_single": ser_single,
                    "recommended_action": recommended,
                    "eta_secs": eta_secs,
                    "pending_frames": pending_frames,
                    "hardware": {
                        "cpu_pct": hw.cpu_pct,
                        "ram_used_gb": hw.ram_used_gb,
                        "ram_total_gb": hw.ram_total_gb,
                        "ram_pct": hw.ram_pct,
                        "gpu_name": hw.gpu_name,
                        "gpu_pct": hw.gpu_pct,
                        "vram_used_mb": hw.vram_used_mb,
                        "vram_total_mb": hw.vram_total_mb,
                        "vram_pct": hw.vram_pct,
                        "gpu_temp_c": hw.gpu_temp_c,
                    },
                    "queue": {
                        "total": total,
                        "ready": ready,
                        "waiting": waiting,
                        "rendering": rendering,
                        "paused": paused,
                        "done": done,
                        "failed": failed,
                        "stopped": stopped,
                    },
                }),
            )
        }
        ("GET", "/jobs") => {
            let state_hash = compute_queue_state_hash(&ctx.manager);
            let jobs_json: Vec<Value> = ctx
                .manager
                .jobs
                .lock()
                .map(|list| {
                    list.iter()
                        .map(|j| {
                            let progress = if j.frames_total > 0 {
                                ((j.frames_done as f64 / j.frames_total as f64) * 1000.0).round() / 10.0
                            } else {
                                0.0
                            };
                            json!({
                                "id": j.id,
                                "number": j.number,
                                "name": j.name,
                                "script": j.script,
                                "state": j.state,
                                "status": map_async_status(j.state),
                                "frames_done": j.frames_done,
                                "frames_total": j.frames_total,
                                "progress": progress,
                                "range_text": j.range_text,
                                "nuke_exe": j.nuke_exe,
                                "outputs": j.outputs,
                                "is_movie": j.is_movie(),
                                "error": j.error,
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            (
                200,
                json!({ "ok": true, "state_hash": state_hash, "count": jobs_json.len(), "jobs": jobs_json }),
            )
        }
        ("GET", "/jobs/status") | ("POST", "/jobs/status") => {
            let jid = qmap
                .get("job_id")
                .map(String::as_str)
                .or_else(|| payload.get("job_id").and_then(|v| v.as_str()))
                .unwrap_or("")
                .trim();
            if jid.is_empty() {
                return (400, json!({ "ok": false, "error": "Missing job_id" }));
            }
            let state_hash = compute_queue_state_hash(&ctx.manager);
            let job_opt = ctx
                .manager
                .jobs
                .lock()
                .ok()
                .and_then(|list| list.iter().find(|x| x.id == jid).cloned());
            match job_opt {
                Some(j) => (200, build_job_status_json(&j, &state_hash)),
                None => (404, json!({ "ok": false, "error": format!("Job not found: {jid}") })),
            }
        }
        ("GET", "/jobs/log_tail") | ("POST", "/jobs/log_tail") => {
            let jid = qmap
                .get("job_id")
                .map(String::as_str)
                .or_else(|| payload.get("job_id").and_then(|v| v.as_str()))
                .unwrap_or("")
                .trim();
            if jid.is_empty() {
                return (400, json!({ "ok": false, "error": "Missing job_id" }));
            }
            let n_lines = qmap
                .get("lines")
                .and_then(|s| s.parse::<usize>().ok())
                .or_else(|| payload.get("lines").and_then(|v| v.as_u64()).map(|v| v as usize))
                .unwrap_or(50)
                .clamp(1, 500);
            let logs_opt = ctx
                .manager
                .jobs
                .lock()
                .ok()
                .and_then(|list| list.iter().find(|x| x.id == jid).map(|j| j.logs.clone()));
            match logs_opt {
                Some(logs) => {
                    let start = logs.len().saturating_sub(n_lines);
                    let tail = &logs[start..];
                    (
                        200,
                        json!({
                            "ok": true,
                            "job_id": jid,
                            "lines": tail.len(),
                            "total_lines": logs.len(),
                            "log_tail": tail.join("\n"),
                        }),
                    )
                }
                None => (404, json!({ "ok": false, "error": format!("Job not found: {jid}") })),
            }
        }
        ("POST", "/preflight") => {
            let script_path = payload
                .get("script_path")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if script_path.is_empty() || !Path::new(&script_path).is_file() {
                return (
                    400,
                    json!({ "ok": false, "error": format!("Script file not found: {script_path}") }),
                );
            }
            let cfg_s = ctx.settings.lock().map(|s| s.clone()).unwrap_or_default();
            let sp = script_path.clone();
            let res = tokio::task::spawn_blocking(move || {
                let p = Path::new(&sp);
                let parsed = parse_nk_file(p, false)?;
                let pf = validate_nk_script(p, parsed.first_frame, parsed.last_frame);
                let configured = collect_nuke_exes(&cfg_s);
                let resolved = resolve_nuke_exe_for_script(p, &configured, &cfg_s.nuke_executable);
                Ok::<Value, String>(json!({
                    "ok": true,
                    "script": sp.replace('\\', "/"),
                    "first_frame": parsed.first_frame,
                    "last_frame": parsed.last_frame,
                    "fps": parsed.fps,
                    "format": parsed.format,
                    "writes": parsed.writes,
                    "detected_nuke_version": resolved.script_version.map(|(a, b)| format!("{a}.{b}")),
                    "resolved_nuke_exe": resolved.exe,
                    "resolve_mode": resolved.mode,
                    "resolve_note": resolved.note,
                    "preflight": pf,
                }))
            })
            .await;
            match res {
                Ok(Ok(val)) => (200, val),
                Ok(Err(e)) => (400, json!({ "ok": false, "error": e })),
                Err(e) => (500, json!({ "ok": false, "error": e.to_string() })),
            }
        }
        ("GET", "/live_nuke") => {
            let (mut list, os_res) = tokio::join!(
                probe_tier1_bridges(),
                tokio::task::spawn_blocking(detect_os_nuke_sessions)
            );
            let seen: HashSet<u32> = list.iter().map(|s| s.pid).filter(|&p| p > 0).collect();
            if let Ok(os_list) = os_res {
                for s in os_list {
                    if s.pid == 0 || !seen.contains(&s.pid) {
                        list.push(s);
                    }
                }
            }
            (200, json!({ "ok": true, "count": list.len(), "sessions": list }))
        }
        ("POST", "/jobs/autofix_write") => {
            if let Some(cached) = check_idempotency(&ctx.idempotency_cache, &payload) {
                return cached;
            }
            let current_hash = compute_queue_state_hash(&ctx.manager);
            if let Some(resp) = check_state_hash(&payload, &current_hash) {
                return resp;
            }
            let dry_run = payload.get("dry_run").and_then(|v| v.as_bool()).unwrap_or(true);
            let script_path = payload.get("script_path").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            let old_out = payload.get("old_output").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            let new_out = payload.get("new_output").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            if script_path.is_empty() || old_out.is_empty() || new_out.is_empty() || !Path::new(&script_path).is_file() {
                return (400, json!({ "ok": false, "error": "Provide existing script_path, old_output, and new_output" }));
            }
            let actions = vec![format!("Patch Write output in '{script_path}': '{old_out}' -> '{new_out}' (backup .autofix_bak)")];
            if dry_run {
                return (
                    200,
                    json!({
                        "ok": true, "dry_run": true, "actions": actions, "risk_tier": 2,
                        "state_hash": current_hash, "backup_path": format!("{script_path}.autofix_bak"),
                    }),
                );
            }
            let resp = match patch_write_file_in_nk(Path::new(&script_path), &old_out, &new_out, true) {
                Ok(changed) => (
                    200,
                    json!({
                        "ok": true, "dry_run": false, "changed": changed,
                        "actions": actions, "risk_tier": 2,
                        "state_hash": compute_queue_state_hash(&ctx.manager),
                        "backup_path": format!("{script_path}.autofix_bak"),
                    }),
                ),
                Err(e) => (400, json!({ "ok": false, "error": e })),
            };
            store_idempotency(&ctx.idempotency_cache, &payload, &resp);
            resp
        }
        ("POST", "/jobs/add") => {
            if let Some(cached) = check_idempotency(&ctx.idempotency_cache, &payload) {
                return cached;
            }
            let current_hash = compute_queue_state_hash(&ctx.manager);
            if let Some(resp) = check_state_hash(&payload, &current_hash) {
                return resp;
            }
            let dry_run = payload.get("dry_run").and_then(|v| v.as_bool()).unwrap_or(true);
            let script_path = payload
                .get("script_path")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if script_path.is_empty() || !Path::new(&script_path).is_file() {
                return (
                    400,
                    json!({ "ok": false, "error": format!("Script file not found: {script_path}") }),
                );
            }
            let name_opt = payload.get("name").and_then(|v| v.as_str()).map(String::from);
            let range_opt = payload.get("range_text").and_then(|v| v.as_str()).map(String::from);
            let use_nukex = payload.get("use_nukex").and_then(|v| v.as_bool());
            let use_gpu = payload.get("use_gpu").and_then(|v| v.as_bool());

            let cfg_s = ctx.settings.lock().map(|s| s.clone()).unwrap_or_default();
            let p = Path::new(&script_path);
            let parsed = match parse_nk_file(p, false) {
                Ok(x) => x,
                Err(e) => return (400, json!({ "ok": false, "error": e })),
            };
            let resolved = resolve_nuke_exe_for_script(p, &collect_nuke_exes(&cfg_s), &cfg_s.nuke_executable);
            let disp_range = range_opt
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(String::from)
                .unwrap_or_else(|| format!("{}-{}", parsed.first_frame, parsed.last_frame));
            let disp_name = name_opt
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(String::from)
                .unwrap_or_else(|| p.file_stem().and_then(|s| s.to_str()).unwrap_or("shot").to_string());
            let actions = vec![format!(
                "Add job '{disp_name}' ({disp_range}) to queue using {}",
                resolved.exe
            )];
            if dry_run {
                return (
                    200,
                    json!({
                        "ok": true,
                        "dry_run": true,
                        "actions": actions,
                        "risk_tier": 1,
                        "state_hash": current_hash,
                        "backup_path": Value::Null,
                        "details": {
                            "name": disp_name,
                            "script_path": script_path.replace('\\', "/"),
                            "range_text": disp_range,
                            "nuke_exe": resolved.exe,
                            "writes_count": parsed.writes.len(),
                        }
                    }),
                );
            }
            let backup_path = backup_queue_file();
            match create_job_from_script_sync(
                &ctx,
                &script_path,
                name_opt.as_deref(),
                range_opt.as_deref(),
                use_nukex,
                use_gpu,
            ) {
                Ok(job) => {
                    (ctx.on_queue_changed)();
                    let resp = (
                        200,
                        json!({
                            "ok": true,
                            "dry_run": false,
                            "job_id": job.id,
                            "name": job.name,
                            "status": map_async_status(job.state),
                            "actions": actions,
                            "risk_tier": 1,
                            "state_hash": compute_queue_state_hash(&ctx.manager),
                            "backup_path": backup_path,
                            "details": { "frames_total": job.frames_total, "nuke_exe": job.nuke_exe },
                        }),
                    );
                    store_idempotency(&ctx.idempotency_cache, &payload, &resp);
                    resp
                }
                Err(e) => (400, json!({ "ok": false, "error": e })),
            }
        }
        ("POST", "/jobs/submit") => {
            let current_hash = compute_queue_state_hash(&ctx.manager);
            if let Some(resp) = check_state_hash(&payload, &current_hash) {
                return resp;
            }
            let dry_run = payload.get("dry_run").and_then(|v| v.as_bool()).unwrap_or(true);
            let all_frames_again = payload.get("all_frames_again").and_then(|v| v.as_bool()).unwrap_or(false);
            let job_id_opt = payload.get("job_id").and_then(|v| v.as_str()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
            let script_opt = payload.get("script_path").and_then(|v| v.as_str()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty());

            if job_id_opt.is_none() && script_opt.is_none() {
                return (400, json!({ "ok": false, "error": "Provide job_id or script_path" }));
            }
            if let Some(ref jid) = job_id_opt {
                let found = ctx.manager.jobs.lock().ok().and_then(|list| list.iter().find(|x| &x.id == jid).cloned());
                let Some(job) = found else {
                    return (404, json!({ "ok": false, "error": format!("Job not found: {jid}") }));
                };
                let is_already_running = ctx
                    .manager
                    .running_jobs
                    .lock()
                    .map(|set| set.contains(jid))
                    .unwrap_or(false);
                if is_already_running && !dry_run {
                    return (
                        200,
                        json!({
                            "ok": true,
                            "dry_run": false,
                            "already_running": true,
                            "job_id": jid,
                            "status": "running",
                            "state_hash": current_hash,
                            "backup_path": Value::Null,
                            "actions": [],
                            "risk_tier": 2,
                        }),
                    );
                }
                let clean_outputs = payload
                    .get("clean_outputs")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(all_frames_again);
                let (files_to_clean, bytes_to_clean) = if clean_outputs {
                    let mode = ctx
                        .settings
                        .lock()
                        .map(|s| s.clean_output_mode.clone())
                        .unwrap_or_else(|_| "pattern".into());
                    let (t, _) = crate::engine::scheduler::collect_clean_targets(&job.outputs, &mode);
                    let bytes: u64 = t
                        .iter()
                        .map(|p| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0))
                        .sum();
                    (t.len(), bytes)
                } else {
                    (0, 0)
                };
                let mut actions = vec![format!(
                    "Submit async render for job '{}' ({}, {})",
                    job.name, job.range_text, job.nuke_exe
                )];
                if clean_outputs && files_to_clean > 0 {
                    actions.push(format!(
                        "Clean {} old output file(s) ({:.2} MB) before re-render",
                        files_to_clean,
                        bytes_to_clean as f64 / (1024.0 * 1024.0)
                    ));
                }
                if dry_run {
                    return (
                        200,
                        json!({
                            "ok": true,
                            "dry_run": true,
                            "actions": actions,
                            "risk_tier": 2,
                            "state_hash": current_hash,
                            "backup_path": Value::Null,
                            "details": {
                                "job_id": jid,
                                "name": job.name,
                                "already_running": is_already_running,
                                "files_to_clean": files_to_clean,
                                "bytes_to_clean": bytes_to_clean
                            },
                        }),
                    );
                }
            } else if let Some(ref sp) = script_opt {
                if !Path::new(sp).is_file() {
                    return (400, json!({ "ok": false, "error": format!("Script file not found: {sp}") }));
                }
                let actions = vec![format!("Add and submit async render for '{sp}'")];
                if dry_run {
                    return (
                        200,
                        json!({
                            "ok": true,
                            "dry_run": true,
                            "actions": actions,
                            "risk_tier": 2,
                            "state_hash": current_hash,
                            "backup_path": Value::Null,
                            "details": { "script_path": sp },
                        }),
                    );
                }
            }

            let backup_path = backup_queue_file();
            let target_id = if let Some(jid) = job_id_opt {
                jid
            } else {
                let sp = script_opt.unwrap();
                match create_job_from_script_sync(&ctx, &sp, None, None, None, None) {
                    Ok(job) => job.id,
                    Err(e) => return (400, json!({ "ok": false, "error": e })),
                }
            };

            let cfg_s = ctx.settings.lock().map(|s| s.clone()).unwrap_or_default();
            let eff_max_r = if ctx.manager.serialize_single.load(Ordering::Relaxed) {
                1
            } else {
                cfg_s.max_renders.max(1) as usize
            };
            let mut should_spawn = false;
            let mut job_name = String::new();
            let mut status_str = "queued";
            if let Ok(mut list) = ctx.manager.jobs.lock() {
                let running_cnt = list
                    .iter()
                    .filter(|j| {
                        matches!(
                            j.state,
                            RenderState::Rendering | RenderState::Starting | RenderState::Finishing | RenderState::Paused
                        )
                    })
                    .count();
                if let Some(j) = list.iter_mut().find(|x| x.id == target_id) {
                    job_name = j.name.clone();
                    RenderManager::refresh_from_nk(j);
                    let configured = collect_nuke_exes(&cfg_s);
                    let res = resolve_nuke_exe_for_script(Path::new(&j.script), &configured, &j.nuke_exe);
                    if !res.exe.is_empty() {
                        j.nuke_exe = res.exe;
                    }
                    let rerender = all_frames_again || j.state == RenderState::Done || j.is_movie();
                    RenderManager::scan_disk_frames(j, rerender);
                    let rem: Vec<i64> = j
                        .frames
                        .iter()
                        .filter(|(_, r)| rerender || r.state == "queued" || r.state == "failed")
                        .map(|(&f, _)| f)
                        .collect();
                    j.chunks = RenderManager::build_chunks_for_job(j, &rem, j.chunk_size);
                    j.workers.clear();
                    if running_cnt < eff_max_r {
                        j.state = RenderState::Rendering;
                        j.started_at = Some(
                            SystemTime::now()
                                .duration_since(UNIX_EPOCH)
                                .map(|d| d.as_secs_f64())
                                .unwrap_or(0.0),
                        );
                        j.ended_at = None;
                        should_spawn = true;
                        status_str = "running";
                    } else {
                        j.state = RenderState::Waiting;
                        j.logs.push(format!(
                            "[Agent] Queue at capacity ({running_cnt}/{eff_max_r}) -> scheduled as Waiting"
                        ));
                        status_str = "queued";
                    }
                }
            }
            ctx.manager.save_queue();
            if should_spawn {
                (ctx.on_submit_job)(target_id.clone());
            }
            (ctx.on_queue_changed)();
            (
                200,
                json!({
                    "ok": true,
                    "dry_run": false,
                    "job_id": target_id,
                    "name": job_name,
                    "status": status_str,
                    "risk_tier": 2,
                    "actions": [if should_spawn { format!("Started async render for '{job_name}'") } else { format!("Queued '{job_name}' as Waiting (respecting slot cap {eff_max_r})") }],
                    "state_hash": compute_queue_state_hash(&ctx.manager),
                    "backup_path": backup_path,
                }),
            )
        }
        ("POST", "/jobs/pause") => {
            let current_hash = compute_queue_state_hash(&ctx.manager);
            if let Some(resp) = check_state_hash(&payload, &current_hash) {
                return resp;
            }
            let dry_run = payload.get("dry_run").and_then(|v| v.as_bool()).unwrap_or(true);
            let jid = payload.get("job_id").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            let found = ctx.manager.jobs.lock().ok().and_then(|list| list.iter().find(|x| x.id == jid).cloned());
            let Some(job) = found else {
                return (404, json!({ "ok": false, "error": format!("Job not found: {jid}") }));
            };
            let actions = vec![format!("Toggle pause/resume on job '{}' ({jid})", job.name)];
            if dry_run {
                return (
                    200,
                    json!({
                        "ok": true, "dry_run": true, "actions": actions, "risk_tier": 1,
                        "state_hash": current_hash, "backup_path": Value::Null,
                        "details": { "job_id": jid, "current_state": job.state },
                    }),
                );
            }
            let backup_path = backup_queue_file();
            let mut next_state = job.state;
            if let Ok(pf) = ctx.manager.pause_flags.lock() {
                if let Some(flag) = pf.get(&jid) {
                    let next_paused = !flag.load(Ordering::Relaxed);
                    flag.store(next_paused, Ordering::Relaxed);
                    next_state = if next_paused { RenderState::Paused } else { RenderState::Rendering };
                    if let Ok(mut list) = ctx.manager.jobs.lock() {
                        if let Some(j) = list.iter_mut().find(|x| x.id == jid) {
                            j.state = next_state;
                        }
                    }
                }
            }
            ctx.manager.save_queue();
            (ctx.on_queue_changed)();
            (
                200,
                json!({
                    "ok": true, "dry_run": false, "job_id": jid, "state": next_state,
                    "actions": actions, "risk_tier": 1,
                    "state_hash": compute_queue_state_hash(&ctx.manager),
                    "backup_path": backup_path,
                }),
            )
        }
        ("POST", "/jobs/cancel") => {
            let current_hash = compute_queue_state_hash(&ctx.manager);
            if let Some(resp) = check_state_hash(&payload, &current_hash) {
                return resp;
            }
            let dry_run = payload.get("dry_run").and_then(|v| v.as_bool()).unwrap_or(true);
            let jid = payload.get("job_id").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            let found = ctx.manager.jobs.lock().ok().and_then(|list| list.iter().find(|x| x.id == jid).cloned());
            let Some(job) = found else {
                return (404, json!({ "ok": false, "error": format!("Job not found: {jid}") }));
            };
            let actions = vec![format!("Stop & kill worker tree for job '{}' ({jid})", job.name)];
            if dry_run {
                return (
                    200,
                    json!({
                        "ok": true, "dry_run": true, "actions": actions, "risk_tier": 1,
                        "state_hash": current_hash, "backup_path": Value::Null,
                        "details": { "job_id": jid, "current_state": job.state },
                    }),
                );
            }
            let backup_path = backup_queue_file();
            let mgr_k = Arc::clone(&ctx.manager);
            let jid_k = jid.clone();
            let _ = tokio::task::spawn_blocking(move || mgr_k.stop_and_kill_jobs(&[jid_k])).await;
            if let Ok(mut list) = ctx.manager.jobs.lock() {
                if let Some(j) = list.iter_mut().find(|x| x.id == jid) {
                    if j.state.is_active() || j.state == RenderState::Waiting {
                        j.state = RenderState::Stopped;
                    }
                }
            }
            ctx.manager.save_queue();
            (ctx.on_queue_changed)();
            (
                200,
                json!({
                    "ok": true, "dry_run": false, "job_id": jid, "status": "cancelled",
                    "actions": actions, "risk_tier": 1,
                    "state_hash": compute_queue_state_hash(&ctx.manager),
                    "backup_path": backup_path,
                }),
            )
        }
        ("POST", "/jobs/remove") => {
            let current_hash = compute_queue_state_hash(&ctx.manager);
            if let Some(resp) = check_state_hash(&payload, &current_hash) {
                return resp;
            }
            let dry_run = payload.get("dry_run").and_then(|v| v.as_bool()).unwrap_or(true);
            let ids: Vec<String> = payload
                .get("job_ids")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().map(|s| s.trim().to_string()))
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            if ids.is_empty() {
                return (400, json!({ "ok": false, "error": "job_ids must be a non-empty array" }));
            }
            let actions = vec![format!("Stop workers and remove {} job(s) from queue", ids.len())];
            if dry_run {
                return (
                    200,
                    json!({
                        "ok": true, "dry_run": true, "actions": actions, "risk_tier": 2,
                        "state_hash": current_hash, "backup_path": Value::Null,
                        "details": { "job_ids": ids },
                    }),
                );
            }
            let backup_path = backup_queue_file();
            let mgr_k = Arc::clone(&ctx.manager);
            let ids_k = ids.clone();
            let _ = tokio::task::spawn_blocking(move || mgr_k.stop_and_kill_jobs(&ids_k)).await;
            if let Ok(mut sf) = ctx.manager.stop_flags.lock() {
                for id in &ids {
                    sf.remove(id);
                }
            }
            if let Ok(mut pf) = ctx.manager.pause_flags.lock() {
                for id in &ids {
                    pf.remove(id);
                }
            }
            let removed_count = if let Ok(mut list) = ctx.manager.jobs.lock() {
                let before = list.len();
                list.retain(|j| !ids.contains(&j.id));
                for (i, j) in list.iter_mut().enumerate() {
                    j.number = i + 1;
                }
                before - list.len()
            } else {
                0
            };
            ctx.manager.save_queue();
            (ctx.on_queue_changed)();
            (
                200,
                json!({
                    "ok": true, "dry_run": false, "removed_count": removed_count,
                    "actions": actions, "risk_tier": 2,
                    "state_hash": compute_queue_state_hash(&ctx.manager),
                    "backup_path": backup_path,
                }),
            )
        }
        _ => (404, json!({ "ok": false, "error": format!("Not found: {method} {path}") })),
    }
}

fn status_reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        409 => "Conflict",
        413 => "Payload Too Large",
        _ => "Internal Server Error",
    }
}

async fn write_json_response(stream: &mut TokioTcpStream, code: u16, body: &Value) {
    let text = serde_json::to_string(body).unwrap_or_else(|_| "{}".into());
    let resp = format!(
        "HTTP/1.1 {code} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
        status_reason(code),
        text.len()
    );
    let _ = tokio::time::timeout(IO_TIMEOUT, stream.write_all(resp.as_bytes())).await;
}

/// Start the authenticated loopback HTTP bridge on `127.0.0.1:<port>` (`0` = OS ephemeral port).
pub async fn start_agent_bridge(
    ctx: Arc<AgentBridgeContext>,
    port: u16,
) -> Result<(String, u16, JoinHandle<()>), String> {
    let listener = TcpListener::bind(("127.0.0.1", port))
        .await
        .map_err(|e| format!("bind agent bridge failed: {e}"))?;
    let actual_port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let instance_id = format!("jkrender-{}", &Uuid::new_v4().simple().to_string()[..8]);
    let info = BridgeInstanceInfo {
        instance_id: instance_id.clone(),
        app: "jkrender".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        pid: std::process::id(),
        port: actual_port,
        host: "127.0.0.1".into(),
        script_path: app_root().to_string_lossy().replace('\\', "/"),
        focused_at: chrono::Utc::now().to_rfc3339(),
        meta: json!({
            "app_name": "RENDER+",
            "os": std::env::consts::OS,
        }),
    };
    let _ = register_instance_to_disk(&ctx.agent_home, &info);
    if ctx.token_override.is_none() {
        let agent_url = resolve_personal_agent_url(&ctx.agent_home);
        let token = load_bridge_token(&ctx.agent_home);
        let info_c = info.clone();
        tokio::spawn(async move {
            notify_agent_register(&agent_url, &token, &info_c).await;
        });
    }

    let sem = Arc::new(Semaphore::new(MAX_CONCURRENT_CONNS));
    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                continue;
            };
            let Ok(permit) = Arc::clone(&sem).try_acquire_owned() else {
                write_json_response(
                    &mut stream,
                    503,
                    &json!({ "ok": false, "error": "Bridge busy: max concurrent requests reached" }),
                )
                .await;
                continue;
            };
            let ctx_c = Arc::clone(&ctx);
            tokio::spawn(async move {
                let _permit = permit;
                let mut reader = BufReader::new(&mut stream);
                let mut req_line = String::new();
                if tokio::time::timeout(IO_TIMEOUT, reader.read_line(&mut req_line))
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .unwrap_or(0)
                    == 0
                {
                    return;
                }
                let parts: Vec<&str> = req_line.trim().split_whitespace().collect();
                if parts.len() < 2 {
                    write_json_response(reader.get_mut(), 400, &json!({ "ok": false, "error": "Bad request line" })).await;
                    return;
                }
                let method = parts[0].to_ascii_uppercase();
                let target = parts[1];
                let (path, query) = target.split_once('?').unwrap_or((target, ""));

                let mut header_bytes = req_line.len();
                let mut content_length = 0usize;
                let mut provided_token = String::new();
                loop {
                    let mut hline = String::new();
                    let n = tokio::time::timeout(IO_TIMEOUT, reader.read_line(&mut hline))
                        .await
                        .ok()
                        .and_then(Result::ok)
                        .unwrap_or(0);
                    if n == 0 || hline == "\r\n" || hline == "\n" {
                        break;
                    }
                    header_bytes += n;
                    if header_bytes > MAX_HEADER_BYTES {
                        write_json_response(reader.get_mut(), 400, &json!({ "ok": false, "error": "Headers too large" })).await;
                        return;
                    }
                    if let Some((k, v)) = hline.split_once(':') {
                        let lk = k.trim().to_ascii_lowercase();
                        let val = v.trim();
                        if lk == "x-agent-token" {
                            provided_token = val.to_string();
                        } else if lk == "content-length" {
                            content_length = val.parse::<usize>().unwrap_or(0);
                        }
                    }
                }

                let expected_token = ctx_c
                    .token_override
                    .clone()
                    .unwrap_or_else(|| load_bridge_token(&ctx_c.agent_home));
                if !constant_time_eq(&provided_token, &expected_token) {
                    write_json_response(
                        reader.get_mut(),
                        401,
                        &json!({ "ok": false, "error": "Unauthorized: invalid or missing X-Agent-Token" }),
                    )
                    .await;
                    return;
                }

                if content_length > MAX_BODY_BYTES {
                    write_json_response(
                        reader.get_mut(),
                        413,
                        &json!({ "ok": false, "error": "Request body exceeds 1 MiB limit" }),
                    )
                    .await;
                    return;
                }
                let mut body = vec![0u8; content_length];
                if content_length > 0
                    && tokio::time::timeout(IO_TIMEOUT, reader.read_exact(&mut body))
                        .await
                        .ok()
                        .and_then(Result::ok)
                        .is_none()
                {
                    write_json_response(
                        reader.get_mut(),
                        400,
                        &json!({ "ok": false, "error": "Incomplete request body" }),
                    )
                    .await;
                    return;
                }

                let (code, resp_json) = handle_request(ctx_c, &method, path, query, &body).await;
                write_json_response(reader.get_mut(), code, &resp_json).await;
            });
        }
    });

    Ok((instance_id, actual_port, handle))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_test_ctx(tmp: &Path, token: &str, submitted: Arc<Mutex<Vec<String>>>) -> Arc<AgentBridgeContext> {
        Arc::new(AgentBridgeContext {
            manager: Arc::new(RenderManager::new()),
            settings: Arc::new(Mutex::new(Settings::default())),
            latest_hw: Arc::new(Mutex::new(HardwareSnapshot::default())),
            on_queue_changed: Arc::new(|| {}),
            on_submit_job: Arc::new(move |jid| {
                if let Ok(mut g) = submitted.lock() {
                    g.push(jid);
                }
            }),
            agent_home: tmp.to_path_buf(),
            token_override: Some(token.into()),
            idempotency_cache: Mutex::new(HashMap::new()),
        })
    }

    #[tokio::test]
    async fn rejects_missing_or_wrong_token_and_unknown_routes() {
        let tmp = std::env::temp_dir().join(format!("rp_ab_auth_{}", Uuid::new_v4().simple()));
        let _ = fs::create_dir_all(&tmp);
        let ctx = mk_test_ctx(&tmp, "secret-token-123", Arc::new(Mutex::new(Vec::new())));
        let (iid, port, handle) = start_agent_bridge(ctx, 0).await.unwrap();
        let client = reqwest::Client::new();
        let base = format!("http://127.0.0.1:{port}");

        assert_eq!(client.get(format!("{base}/health")).send().await.unwrap().status().as_u16(), 401);
        assert_eq!(
            client
                .get(format!("{base}/health"))
                .header("X-Agent-Token", "wrong")
                .send()
                .await
                .unwrap()
                .status()
                .as_u16(),
            401
        );
        assert_eq!(
            client
                .get(format!("{base}/health"))
                .header("X-Agent-Token", "secret-token-123")
                .send()
                .await
                .unwrap()
                .status()
                .as_u16(),
            200
        );
        let caps: Value = client
            .get(format!("{base}/capabilities"))
            .header("X-Agent-Token", "secret-token-123")
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(caps["protocol_version"], "2.0");
        assert_eq!(compute_recommended_action(95.0, 50.0, 50.0, 1, 2), "defer");
        assert_eq!(compute_recommended_action(50.0, 50.0, 50.0, 2, 2), "queue");
        assert_eq!(compute_recommended_action(50.0, 50.0, 50.0, 0, 2), "accept");
        for forbidden in ["/exec", "/shell", "/eval"] {
            assert_eq!(
                client
                    .post(format!("{base}{forbidden}"))
                    .header("X-Agent-Token", "secret-token-123")
                    .json(&json!({ "cmd": "whoami" }))
                    .send()
                    .await
                    .unwrap()
                    .status()
                    .as_u16(),
                404
            );
        }

        handle.abort();
        unregister_instance_from_disk(&tmp, &iid);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn registers_prunes_stale_and_unregisters_instances_json() {
        let tmp = std::env::temp_dir().join(format!("rp_ab_reg_{}", Uuid::new_v4().simple()));
        let _ = fs::create_dir_all(&tmp);
        let stale = json!({
            "jkrender-dead0000": {
                "instance_id": "jkrender-dead0000",
                "app": "jkrender",
                "version": "3.0.0",
                "pid": 999999,
                "port": 1,
                "host": "127.0.0.1",
                "script_path": "",
                "focused_at": "2026-01-01T00:00:00Z",
                "meta": {}
            }
        });
        fs::write(tmp.join("instances.json"), serde_json::to_string(&stale).unwrap()).unwrap();

        let ctx = mk_test_ctx(&tmp, "tok", Arc::new(Mutex::new(Vec::new())));
        let (iid, port, handle) = start_agent_bridge(ctx, 0).await.unwrap();
        assert!(port > 0);

        let reg: Value = serde_json::from_str(&fs::read_to_string(tmp.join("instances.json")).unwrap()).unwrap();
        assert!(reg.get("jkrender-dead0000").is_none());
        assert_eq!(reg.get(&iid).unwrap().get("port").unwrap().as_u64().unwrap() as u16, port);

        unregister_instance_from_disk(&tmp, &iid);
        let reg2: Value = serde_json::from_str(&fs::read_to_string(tmp.join("instances.json")).unwrap()).unwrap();
        assert!(reg2.get(&iid).is_none());

        handle.abort();
        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn write_dry_run_default_drift_abort_and_async_lifecycle() {
        let tmp = std::env::temp_dir().join(format!("rp_ab_life_{}", Uuid::new_v4().simple()));
        let _ = fs::create_dir_all(&tmp);
        let nk = tmp.join("SC01_0010_comp_v01.nk");
        fs::write(
            &nk,
            "Root {\n first_frame 1\n last_frame 5\n fps 24\n}\nWrite {\n name W1\n file \"E:/out/shot.####.exr\"\n}\n",
        )
        .unwrap();

        let submitted = Arc::new(Mutex::new(Vec::new()));
        let ctx = mk_test_ctx(&tmp, "tok-life", Arc::clone(&submitted));
        let mgr_c = Arc::clone(&ctx.manager);
        let (iid, port, handle) = start_agent_bridge(ctx, 0).await.unwrap();
        let client = reqwest::Client::new();
        let base = format!("http://127.0.0.1:{port}");

        // 1. Default dry_run=true on add
        let dr: Value = client
            .post(format!("{base}/jobs/add"))
            .header("X-Agent-Token", "tok-life")
            .json(&json!({ "script_path": nk.to_string_lossy() }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(dr["dry_run"], true);
        assert_eq!(dr["risk_tier"], 1);
        let h0 = dr["state_hash"].as_str().unwrap().to_string();
        assert_eq!(mgr_c.jobs.lock().unwrap().len(), 0);

        // 2. Mismatched state_hash aborts with 409
        let drift = client
            .post(format!("{base}/jobs/add"))
            .header("X-Agent-Token", "tok-life")
            .json(&json!({ "script_path": nk.to_string_lossy(), "dry_run": false, "state_hash": "deadbeefdeadbeef" }))
            .send()
            .await
            .unwrap();
        assert_eq!(drift.status().as_u16(), 409);

        // 3. Apply add with matching state_hash
        let added: Value = client
            .post(format!("{base}/jobs/add"))
            .header("X-Agent-Token", "tok-life")
            .json(&json!({ "script_path": nk.to_string_lossy(), "dry_run": false, "state_hash": h0 }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(added["ok"], true);
        let jid = added["job_id"].as_str().unwrap().to_string();
        let h1 = added["state_hash"].as_str().unwrap().to_string();
        assert_ne!(h0, h1);

        // 4. Submit -> status -> log_tail -> cancel -> remove
        let sub_dr: Value = client
            .post(format!("{base}/jobs/submit"))
            .header("X-Agent-Token", "tok-life")
            .json(&json!({ "job_id": jid }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(sub_dr["dry_run"], true);
        assert_eq!(sub_dr["risk_tier"], 2);

        let sub: Value = client
            .post(format!("{base}/jobs/submit"))
            .header("X-Agent-Token", "tok-life")
            .json(&json!({ "job_id": jid, "dry_run": false, "state_hash": h1 }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(sub["status"], "running");
        assert_eq!(submitted.lock().unwrap().len(), 1);

        let _guard = mgr_c.acquire_job_run_guard(&jid).unwrap();
        let dup: Value = client
            .post(format!("{base}/jobs/submit"))
            .header("X-Agent-Token", "tok-life")
            .json(&json!({ "job_id": jid, "dry_run": false }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(dup["already_running"], true);
        drop(_guard);

        let st: Value = client
            .get(format!("{base}/jobs/status?job_id={jid}"))
            .header("X-Agent-Token", "tok-life")
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(st["ok"], true);
        assert_eq!(st["job_id"], jid);

        let lt: Value = client
            .get(format!("{base}/jobs/log_tail?job_id={jid}&lines=10"))
            .header("X-Agent-Token", "tok-life")
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(lt["ok"], true);

        let cancel: Value = client
            .post(format!("{base}/jobs/cancel"))
            .header("X-Agent-Token", "tok-life")
            .json(&json!({ "job_id": jid, "dry_run": false }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(cancel["status"], "cancelled");

        let rm: Value = client
            .post(format!("{base}/jobs/remove"))
            .header("X-Agent-Token", "tok-life")
            .json(&json!({ "job_ids": [jid], "dry_run": false }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(rm["removed_count"], 1);

        handle.abort();
        unregister_instance_from_disk(&tmp, &iid);
        let _ = fs::remove_dir_all(&tmp);
    }
}
