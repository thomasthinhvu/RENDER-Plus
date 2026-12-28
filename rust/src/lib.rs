#![forbid(unsafe_code)]
//! RENDER+ v3.00 — 100% Safe Rust + Tauri v2 backend.

pub mod core;
pub mod engine;
pub mod hw;
pub mod net;

use crate::core::ipc_bus::{Throttle, DEFAULT_INTERVAL};
use crate::core::models::{RenderState, ScriptInfo, SessionState, Settings};
use crate::core::paths::{
    app_root, atomic_write_string, discover_nuke_executables, discover_openrv, find_ffmpeg,
    nuke_major_version, presets_file, queue_file, resolve_nuke_exe_for_script, session_file,
    settings_file,
};
use crate::core::process::silent;
use crate::core::theme_sync::{read_shared_theme, start_theme_watcher, SharedThemePayload};
use crate::engine::batch_scan::{
    group_latest_versions, matches_search_query, scan_nk_folders, GroupedShotRow,
};
use crate::engine::exr_color_qc::{
    decode_exr_planar, grade_to_rgba8_channel, load_cube_lut, CubeLut, PixelQcReport, PlanarRgb,
};
use crate::engine::frame_spec::{expand_frame_path, parse_frames};
use crate::engine::local_cache::{pre_localize_and_heal, pre_localize_script_reads};
use crate::engine::nk_parser::parse_nk_file;
use crate::engine::preflight::{patch_write_file_in_nk, validate_nk_script, PreflightResult};
use crate::engine::scheduler::{
    run_job_workers, should_yield_heavy_concurrent_movie, RenderJobState, RenderManager,
};
use crate::hw::live_nuke::{
    detect_os_nuke_sessions, install_nuke_hook, probe_tier1_bridges, LiveNukeSession,
};
use crate::hw::telemetry::{
    sample_hardware_fast, spawn_gpu_stream, GpuMetrics, HardwareSnapshot,
};
use crate::hw::turbo::{activate_turbo, compute_smart_hw_plan, restore_idle, SmartHwPlan};
use crate::net::agent_bridge::{
    load_bridge_token, notify_agent_unregister, resolve_agent_home, resolve_personal_agent_url,
    start_agent_bridge, unregister_instance_from_disk, AgentBridgeContext,
};
use crate::net::app_vault::{check_for_update, download_verified_update, UpdateCheckResult};
use crate::net::farm::{
    collect_node_profile, install_slave_service, scan_lan_udp, send_notification,
    spawn_mobile_web_monitor, spawn_slave_beacon_and_server, FarmNodeInfo,
};
use crate::net::kitsu_client::{
    auto_update_kitsu_after_render, fetch_kitsu_filter_options, fetch_open_projects,
    fetch_task_statuses, probe_sso_session, query_kitsu_shot_names, KitsuFilterOptions,
    KitsuSessionInfo,
};
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use sysinfo::{Disks, Networks, System};
use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, State, Window, WindowEvent};
use uuid::Uuid;

pub struct AppState {
    pub settings: Arc<Mutex<Settings>>,
    pub session: Mutex<SessionState>,
    pub manager: Arc<RenderManager>,
    pub throttle: Arc<Throttle>,
    pub kitsu_session: Arc<tokio::sync::Mutex<Option<KitsuSessionInfo>>>,
    pub latest_hw: Arc<Mutex<HardwareSnapshot>>,
    pub gpu_shared: Arc<Mutex<GpuMetrics>>,
    pub bridge_instance_id: Arc<Mutex<Option<String>>>,
    pub slave_active: Arc<AtomicBool>,
    pub slave_idle_only: Arc<AtomicBool>,
    pub web_monitor_active: Arc<AtomicBool>,
    pub preview_planar_cache: Arc<Mutex<Vec<((String, u64), Arc<PlanarRgb>)>>>,
    pub lut_cache: Arc<Mutex<Vec<((String, u64), Arc<CubeLut>)>>>,
}

fn file_mtime_secs(path: &Path) -> u64 {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[derive(Serialize)]
pub struct InitialPayload {
    pub settings: Settings,
    pub session: SessionState,
    pub theme: SharedThemePayload,
    pub kitsu_session: Option<KitsuSessionInfo>,
    pub jobs: Vec<RenderJobState>,
    pub nuke_exes: Vec<String>,
    pub openrv_exes: Vec<String>,
    pub ffmpeg_exe: Option<String>,
    pub presets: Value,
    pub manuals: Vec<(String, String)>,
    pub app_version: String,
    pub cpu_count: usize,
    pub ram_total_gb: u32,
}

#[derive(Serialize)]
pub struct PreviewImagePayload {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
    pub qc: PixelQcReport,
}

fn load_presets_json() -> Value {
    fs::read_to_string(presets_file())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| serde_json::json!({ "Default": {} }))
}

fn list_manuals() -> Vec<(String, String)> {
    let docs = app_root().join("docs");
    let defs = [
        ("Tiếng Việt", "TRender_manual_vi.pdf"),
        ("English", "JKrender_manual_en.pdf"),
    ];
    defs.iter()
        .filter_map(|(lbl, fname)| {
            let p = docs.join(fname);
            p.is_file()
                .then(|| ((*lbl).into(), p.to_string_lossy().replace('\\', "/")))
        })
        .collect()
}

fn emit_jobs_snapshot(app: &AppHandle, mgr: &RenderManager) {
    if let Ok(jobs) = mgr.jobs.lock() {
        let _ = app.emit("queue-snapshot", &*jobs);
    }
}

#[tauri::command]
async fn get_initial_state(state: State<'_, AppState>) -> Result<InitialPayload, String> {
    let settings = state.settings.lock().map_err(|e| e.to_string())?.clone();
    let session = state.session.lock().map_err(|e| e.to_string())?.clone();
    let theme = read_shared_theme();
    let kitsu_session = crate::net::kitsu_client::restore_or_refresh_kitsu_session().await;
    if let Some(ref ks) = kitsu_session {
        *state.kitsu_session.lock().await = Some(ks.clone());
    }
    let jobs = state.manager.jobs.lock().map_err(|e| e.to_string())?.clone();
    let hw = state.latest_hw.lock().map_err(|e| e.to_string())?.clone();
    let cpu_count = hw.core_pcts.len().max(num_cpus_fallback());
    let ram_total_gb = if hw.ram_total_gb > 0.0 {
        hw.ram_total_gb.round() as u32
    } else {
        64
    };
    Ok(InitialPayload {
        settings,
        session,
        theme,
        kitsu_session,
        jobs,
        nuke_exes: discover_nuke_executables(),
        openrv_exes: discover_openrv(),
        ffmpeg_exe: find_ffmpeg(),
        presets: load_presets_json(),
        manuals: list_manuals(),
        app_version: "3.30".into(),
        cpu_count,
        ram_total_gb,
    })
}

fn num_cpus_fallback() -> usize {
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(8)
}

#[tauri::command]
async fn save_settings(settings: Settings, state: State<'_, AppState>) -> Result<(), String> {
    let web_mon = settings
        .extra
        .get("web_monitor_enabled")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    state.web_monitor_active.store(web_mon, Ordering::Relaxed);
    let json = settings.to_json();
    *state.settings.lock().map_err(|e| e.to_string())? = settings;
    atomic_write_string(&settings_file(), &json).map_err(|e| format!("save settings failed: {e}"))
}

#[tauri::command]
async fn save_session_state(session: SessionState, state: State<'_, AppState>) -> Result<(), String> {
    let json = session.to_json();
    *state.session.lock().map_err(|e| e.to_string())? = session;
    atomic_write_string(&session_file(), &json).map_err(|e| format!("save session failed: {e}"))
}

#[tauri::command]
async fn reset_settings_defaults(state: State<'_, AppState>) -> Result<Settings, String> {
    let def = Settings::default();
    let json = def.to_json();
    *state.settings.lock().map_err(|e| e.to_string())? = def.clone();
    atomic_write_string(&settings_file(), &json).map_err(|e| format!("reset settings failed: {e}"))?;
    Ok(def)
}

#[tauri::command]
async fn auto_detect_nuke() -> Result<Vec<String>, String> {
    Ok(discover_nuke_executables())
}

#[tauri::command]
async fn auto_detect_openrv() -> Result<Vec<String>, String> {
    Ok(discover_openrv())
}

#[tauri::command]
async fn kitsu_login_manual(
    url: String,
    email: String,
    password: String,
    state: State<'_, AppState>,
) -> Result<KitsuSessionInfo, String> {
    let api = crate::net::kitsu_client::normalize_api_url(&url);
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .map_err(|e| e.to_string())?;
    let resp = client
        .post(format!("{api}/auth/login"))
        .json(&serde_json::json!({ "email": email, "password": password }))
        .send()
        .await
        .map_err(|e| format!("Kitsu login failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Kitsu login HTTP {}", resp.status()));
    }
    let val: Value = resp.json().await.map_err(|e| e.to_string())?;
    let tok = val
        .get("access_token")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let refresh_tok = val
        .get("refresh_token")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if tok.is_empty() {
        return Err("Invalid Kitsu credentials".into());
    }
    let existing = crate::net::kitsu_client::load_stored_kitsu_auth();
    let active_pid = existing.as_ref().map(|a| a.active_project_id.clone()).unwrap_or_default();
    let active_pname = existing.as_ref().map(|a| a.active_project_name.clone()).unwrap_or_default();
    let sess = KitsuSessionInfo {
        authenticated: true,
        api_url: api.clone(),
        token: tok.clone(),
        user_name: email.clone(),
        active_project_id: active_pid.clone(),
        active_project_name: active_pname.clone(),
    };
    *state.kitsu_session.lock().await = Some(sess.clone());
    use base64::Engine;
    let pw_b64 = base64::engine::general_purpose::STANDARD.encode(password.as_bytes());
    crate::net::kitsu_client::save_stored_kitsu_auth(&crate::net::kitsu_client::StoredKitsuAuth {
        api_url: api,
        access_token: tok,
        refresh_token: refresh_tok,
        user_name: email.clone(),
        email,
        password_b64: pw_b64,
        active_project_id: active_pid,
        active_project_name: active_pname,
    });
    if let Ok(mut s) = state.settings.lock() {
        s.extra.insert("kitsu_url".into(), Value::String(sess.api_url.clone()));
        let _ = atomic_write_string(&settings_file(), &s.to_json());
    }
    Ok(sess)
}

#[derive(Serialize)]
pub struct KitsuProjectsPayload {
    pub session: Option<KitsuSessionInfo>,
    pub projects: Vec<(String, String)>,
}

#[tauri::command]
async fn kitsu_list_projects(state: State<'_, AppState>) -> Result<KitsuProjectsPayload, String> {
    let mut sess = state.kitsu_session.lock().await.clone();
    if sess.is_none() {
        sess = probe_sso_session().await;
        if let Some(ref s) = sess {
            *state.kitsu_session.lock().await = Some(s.clone());
        }
    }
    let Some(mut s) = sess else {
        return Ok(KitsuProjectsPayload { session: None, projects: Vec::new() });
    };
    if s.active_project_id.is_empty() {
        if let Ok(cfg) = state.settings.lock() {
            if let Some(pid) = cfg.extra.get("kitsu_project_id").and_then(|v| v.as_str()) {
                s.active_project_id = pid.to_string();
            }
            if let Some(pname) = cfg.extra.get("kitsu_project_name").and_then(|v| v.as_str()) {
                s.active_project_name = pname.to_string();
            }
        }
    }
    let projects = fetch_open_projects(&s.api_url, &s.token).await?;
    Ok(KitsuProjectsPayload { session: Some(s), projects })
}

#[tauri::command]
async fn kitsu_set_active_project(
    project_id: String,
    project_name: String,
    state: State<'_, AppState>,
) -> Result<KitsuSessionInfo, String> {
    let mut guard = state.kitsu_session.lock().await;
    if let Some(ref mut s) = *guard {
        s.active_project_id = project_id.clone();
        s.active_project_name = project_name.clone();
    }
    let updated = guard.clone().ok_or("Not connected to Kitsu")?;
    drop(guard);
    if let Some(mut auth) = crate::net::kitsu_client::load_stored_kitsu_auth() {
        auth.active_project_id = project_id.clone();
        auth.active_project_name = project_name.clone();
        crate::net::kitsu_client::save_stored_kitsu_auth(&auth);
    }
    if let Ok(mut cfg) = state.settings.lock() {
        cfg.extra.insert("kitsu_project_id".into(), Value::String(project_id));
        cfg.extra.insert("kitsu_project_name".into(), Value::String(project_name));
        let _ = atomic_write_string(&settings_file(), &cfg.to_json());
    }
    Ok(updated)
}

#[tauri::command]
async fn kitsu_logout(state: State<'_, AppState>) -> Result<(), String> {
    *state.kitsu_session.lock().await = None;
    crate::net::kitsu_client::clear_stored_kitsu_auth();
    Ok(())
}

#[tauri::command]
async fn kitsu_list_task_statuses(
    project_id: String,
    state: State<'_, AppState>,
) -> Result<Vec<(String, String)>, String> {
    let mut sess = state.kitsu_session.lock().await.clone();
    if sess.is_none() {
        sess = probe_sso_session().await;
        if let Some(ref s) = sess {
            *state.kitsu_session.lock().await = Some(s.clone());
        }
    }
    let Some(s) = sess else {
        return Ok(Vec::new());
    };
    let pid = if !project_id.trim().is_empty() {
        project_id
    } else if !s.active_project_id.is_empty() {
        s.active_project_id.clone()
    } else {
        state
            .settings
            .lock()
            .ok()
            .and_then(|cfg| cfg.extra.get("kitsu_project_id").and_then(|v| v.as_str()).map(str::to_string))
            .unwrap_or_default()
    };
    fetch_task_statuses(&s.api_url, &pid, &s.token).await
}

#[tauri::command]
async fn inspect_nk_script(path: String, include_disabled: bool) -> Result<ScriptInfo, String> {
    tokio::task::spawn_blocking(move || parse_nk_file(Path::new(&path), include_disabled))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn run_preflight(path: String, first: i64, last: i64) -> Result<PreflightResult, String> {
    tokio::task::spawn_blocking(move || validate_nk_script(Path::new(&path), first, last))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn autofix_write_path(
    nk_path: String,
    old_out: String,
    new_out: String,
    backup: bool,
) -> Result<bool, String> {
    tokio::task::spawn_blocking(move || {
        patch_write_file_in_nk(Path::new(&nk_path), &old_out, &new_out, backup)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[allow(clippy::too_many_arguments)]
fn collect_configured_nuke_exes(settings: &Settings) -> Vec<String> {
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

#[tauri::command]
async fn add_job_from_script(
    name: String,
    script: String,
    range_text: String,
    outputs: Vec<(String, String)>,
    nuke_exe: String,
    slate: bool,
    use_nukex: bool,
    use_gpu: bool,
    proxy_mode: bool,
    use_local_file_cache: bool,
    auto_update_localization: bool,
    state: State<'_, AppState>,
    app: AppHandle,
) -> Result<RenderJobState, String> {
    let parsed = parse_nk_file(Path::new(&script), false).ok();
    let frames = parse_frames(&range_text);
    let first = *frames.first().unwrap_or(&1);
    let last = *frames.last().unwrap_or(&100);
    let effective_range = if slate && !frames.is_empty() {
        format!("{}-{}", first - 1, last)
    } else {
        range_text
    };
    let snap_dir = settings_file()
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("snapshots");
    let _ = fs::create_dir_all(&snap_dir);
    let id = Uuid::new_v4().to_string();
    let snap = snap_dir.join(format!("snapshot_{id}.nk"));
    if Path::new(&script).is_file() {
        let _ = fs::copy(&script, &snap);
    }

    let cfg_s = state.settings.lock().map_err(|e| e.to_string())?.clone();
    let auto_match_nuke = cfg_s
        .extra
        .get("auto_match_nuke_version")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let mut resolved_exe = nuke_exe;
    let mut init_logs = vec!["Added to RENDER+ queue".to_string()];
    if auto_match_nuke && Path::new(&script).is_file() {
        let configured = collect_configured_nuke_exes(&cfg_s);
        let fallback = if !resolved_exe.trim().is_empty() {
            resolved_exe.clone()
        } else {
            cfg_s.nuke_executable.clone()
        };
        let res = resolve_nuke_exe_for_script(Path::new(&script), &configured, &fallback);
        if !res.exe.is_empty() {
            resolved_exe = res.exe;
        }
        if !res.note.is_empty() {
            init_logs.push(res.note);
        }
    }
    let mut jobs = state.manager.jobs.lock().map_err(|e| e.to_string())?;
    let number = jobs.len() + 1;
    let mut job = RenderJobState {
        id,
        number,
        name,
        script,
        snapshot: snap.to_string_lossy().replace('\\', "/"),
        nuke_exe: resolved_exe,
        range_text: effective_range,
        first,
        last,
        slate,
        use_nukex,
        use_gpu,
        proxy_mode,
        use_local_file_cache,
        auto_update_localization,
        workers_target: cfg_s.default_workers.max(1),
        threads: cfg_s.default_threads.max(1),
        ram_gb: cfg_s.default_ram_gb.max(1),
        chunk_size: cfg_s.default_chunk_size.max(1),
        state: RenderState::Ready,
        picked: false,
        depends_on: None,
        outputs,
        frames_done: 0,
        frames_total: 0,
        frames: BTreeMap::new(),
        chunks: Vec::new(),
        workers: Vec::new(),
        logs: init_logs,
        script_mtime: 0,
        started_at: None,
        ended_at: None,
        format_info: parsed.as_ref().map(|p| p.format.clone()).unwrap_or_default(),
        fps: parsed.as_ref().map(|p| p.fps).unwrap_or(24.0),
        error: String::new(),
        bottleneck_tag: String::new(),
    };
    RenderManager::init_frames_and_chunks(&mut job);
    if job.frames_total > 0 && job.frames_done == job.frames_total {
        job.state = RenderState::Done;
    }
    jobs.push(job.clone());
    drop(jobs);
    state.manager.save_queue();
    emit_jobs_snapshot(&app, &state.manager);
    Ok(job)
}

fn spawn_job_execution(
    jid: String,
    settings: Settings,
    mgr: Arc<RenderManager>,
    gpu_shared: Arc<Mutex<GpuMetrics>>,
    th: Arc<Throttle>,
    kitsu_session: Arc<tokio::sync::Mutex<Option<KitsuSessionInfo>>>,
    app: AppHandle,
) {
    let Some(run_guard) = mgr.acquire_job_run_guard(&jid) else {
        // Prevent double-submit / overlapping worker pools for the same job_id.
        return;
    };
    let stop_flag = Arc::new(AtomicBool::new(false));
    let pause_flag = Arc::new(AtomicBool::new(false));
    if let Ok(mut sf) = mgr.stop_flags.lock() {
        sf.insert(jid.clone(), Arc::clone(&stop_flag));
    }
    if let Ok(mut pf) = mgr.pause_flags.lock() {
        pf.insert(jid.clone(), Arc::clone(&pause_flag));
    }
    std::thread::spawn(move || {
        let _run_guard = run_guard;
        let mgr_u = Arc::clone(&mgr);
        let th_u = Arc::clone(&th);
        let app_u = app.clone();
        let th_l = Arc::clone(&th);
        let app_l = app.clone();
        run_job_workers(
            jid.clone(),
            settings.clone(),
            Arc::clone(&mgr),
            Arc::clone(&gpu_shared),
            stop_flag.clone(),
            pause_flag,
            Arc::new(move || {
                if th_u.allow("render-state", DEFAULT_INTERVAL) {
                    emit_jobs_snapshot(&app_u, &mgr_u);
                }
            }),
            Arc::new(move |line| {
                if th_l.allow("worker-logs", DEFAULT_INTERVAL) {
                    let _ = app_l.emit("worker-log-line", line);
                }
            }),
        );
        th.reset("render-state");
        emit_jobs_snapshot(&app, &mgr);

        let stopped = stop_flag.load(Ordering::Relaxed);
        if !stopped {
            // Auto-Heal 1 pass for corrupt / suspiciously tiny EXR frames before Done/Kitsu.
            if settings.auto_heal_bad_frames {
                let heal_info = mgr.jobs.lock().ok().and_then(|list| {
                    let j = list.iter().find(|x| x.id == jid)?;
                    if j.state != RenderState::Done || j.is_movie() {
                        return None;
                    }
                    let bad = engine::scheduler::detect_bad_exr_frames(j);
                    if !bad.is_empty() && bad.len() <= 25 {
                        Some(bad)
                    } else {
                        None
                    }
                });
                if let Some(bad_frames) = heal_info {
                    if let Ok(mut list) = mgr.jobs.lock() {
                        if let Some(j) = list.iter_mut().find(|x| x.id == jid) {
                            j.logs.push(format!(
                                "[Auto-Heal] Detected {} corrupt/tiny EXR frame(s): {:?} — re-rendering 1 pass",
                                bad_frames.len(),
                                bad_frames
                            ));
                            for &f in &bad_frames {
                                if let Some(fr) = j.frames.get_mut(&f) {
                                    let _ = fs::remove_file(&fr.output_path);
                                    fr.state = "queued".into();
                                    fr.size_bytes = 0;
                                }
                            }
                            j.frames_done = j.frames.values().filter(|r| r.state == "done" || r.state == "skipped").count();
                            j.chunks = RenderManager::build_chunks_for_job(j, &bad_frames, j.chunk_size.max(bad_frames.len()));
                            j.state = RenderState::Rendering;
                        }
                    }
                    mgr.save_queue();
                    emit_jobs_snapshot(&app, &mgr);
                    let mgr_h = Arc::clone(&mgr);
                    let th_h = Arc::clone(&th);
                    let app_h = app.clone();
                    run_job_workers(
                        jid.clone(),
                        settings.clone(),
                        Arc::clone(&mgr),
                        Arc::clone(&gpu_shared),
                        stop_flag.clone(),
                        Arc::new(AtomicBool::new(false)),
                        Arc::new(move || {
                            if th_h.allow("render-state", DEFAULT_INTERVAL) {
                                emit_jobs_snapshot(&app_h, &mgr_h);
                            }
                        }),
                        Arc::new(|_| {}),
                    );
                    if let Ok(mut list) = mgr.jobs.lock() {
                        if let Some(j) = list.iter_mut().find(|x| x.id == jid) {
                            let still_bad = engine::scheduler::detect_bad_exr_frames(j);
                            if !still_bad.is_empty() {
                                j.state = RenderState::Failed;
                                j.error = format!("Auto-heal failed for EXR frame(s): {:?}", still_bad);
                                j.logs.push(format!("ERROR: {}", j.error));
                            } else {
                                j.logs.push("[Auto-Heal] All bad EXR frame(s) recovered.".into());
                            }
                        }
                    }
                    mgr.save_queue();
                    emit_jobs_snapshot(&app, &mgr);
                }
            }

            // Record bottleneck telemetry & history on completion.
            let gpu_snap = gpu_shared.lock().ok().map(|g| (g.gpu_pct as f32, g.vram_used_mb as f64 / 1024.0, g.vram_pct as f32));
            let (is_done, script_p, out_p) = {
                let mut res = (false, String::new(), String::new());
                if let Ok(mut list) = mgr.jobs.lock() {
                    if let Some(j) = list.iter_mut().find(|x| x.id == jid) {
                        let out = j.outputs.first().map(|(_, p)| p.clone()).unwrap_or_default();
                        let done = j.state == RenderState::Done;
                        if done && j.frames_total > 0 {
                            let elapsed = match (j.started_at, j.ended_at) {
                                (Some(s), Some(e)) if e > s => e - s,
                                _ => 0.0,
                            };
                            let avg_spf = if elapsed > 0.0 { elapsed / j.frames_total as f64 } else { 0.0 };
                            let (gpu_pct, vram_used_gb, vram_pct) = gpu_snap.unwrap_or((0.0, 0.0, 0.0));
                            let is_net = engine::scheduler::is_network_output_path(&out, &settings.network_mount_prefixes);
                            let tag = engine::history::classify_bottleneck(gpu_pct, vram_pct, is_net, avg_spf);
                            j.bottleneck_tag = tag.clone();
                            let total_bytes: u64 = j.frames.values().map(|f| f.size_bytes).sum();
                            let avg_fb = total_bytes / (j.frames_total.max(1) as u64);
                            engine::history::record_history_entry(engine::history::RenderHistoryEntry {
                                shot: j.name.clone(),
                                nuke_major: 13,
                                workers: j.workers_target,
                                peak_vram_gb: vram_used_gb,
                                avg_spf,
                                frames: j.frames_total,
                                recorded_at: chrono::Utc::now().to_rfc3339(),
                                avg_frame_bytes: avg_fb,
                                gpu_avg_pct: gpu_pct,
                                vram_peak_pct: vram_pct,
                                bottleneck_tag: tag,
                            });
                        }
                        res = (done, j.script.clone(), out);
                    }
                }
                res
            };
            // 1. Async Background Check Frames + Pixel QC (never blocks next shot!)
            if is_done && (settings.check_frames || settings.check_pixels) {
                let mgr_qc = Arc::clone(&mgr);
                let app_qc = app.clone();
                let set_qc = settings.clone();
                let jid_qc = jid.clone();
                std::thread::spawn(move || {
                    let job_clone = mgr_qc.jobs.lock().ok().and_then(|list| list.iter().find(|x| x.id == jid_qc).cloned());
                    if let Some(mut j) = job_clone {
                        if set_qc.check_frames {
                            RenderManager::scan_disk_frames(&mut j, false);
                        }
                        if set_qc.check_pixels {
                            RenderManager::check_job_pixels(&mut j);
                        }
                        if let Ok(mut list) = mgr_qc.jobs.lock() {
                            if let Some(orig) = list.iter_mut().find(|x| x.id == jid_qc) {
                                orig.frames = j.frames;
                                orig.frames_done = j.frames_done;
                            }
                        }
                        mgr_qc.save_queue();
                        emit_jobs_snapshot(&app_qc, &mgr_qc);
                    }
                });
            }

            // 1b. Kitsu Auto-Update only when job finished cleanly (skip failed shots)
            if is_done && settings.kitsu_auto_update && !script_p.is_empty() {
                let mgr_k = Arc::clone(&mgr);
                let app_k = app.clone();
                let set_k = settings.clone();
                let ks_arc = Arc::clone(&kitsu_session);
                let jid_k = jid.clone();
                tauri::async_runtime::spawn(async move {
                    let mut sess = ks_arc.lock().await.clone();
                    if sess.is_none() {
                        sess = probe_sso_session().await;
                        if let Some(ref s) = sess {
                            *ks_arc.lock().await = Some(s.clone());
                        }
                    }
                    let msg = match auto_update_kitsu_after_render(sess, &set_k, &script_p, &out_p).await {
                        Ok(m) => m,
                        Err(e) => e,
                    };
                    if let Ok(mut list) = mgr_k.jobs.lock() {
                        if let Some(j) = list.iter_mut().find(|x| x.id == jid_k) {
                            j.logs.push(msg);
                        }
                    }
                    mgr_k.save_queue();
                    emit_jobs_snapshot(&app_k, &mgr_k);
                });
            }

            // 2. Promote Waiting shots (always) and Ready shots (if auto_next) up to `max_renders`
            let mut promoted_ids = Vec::new();
            let max_r = if mgr.serialize_single.load(Ordering::Relaxed) {
                1
            } else {
                settings.max_renders.max(1) as usize
            };
            if let Ok(mut list) = mgr.jobs.lock() {
                loop {
                    let running_cnt = list
                        .iter()
                        .filter(|j| {
                            matches!(
                                j.state,
                                RenderState::Rendering
                                    | RenderState::Starting
                                    | RenderState::Finishing
                                    | RenderState::Paused
                            )
                        })
                        .count();
                    if running_cnt >= max_r {
                        break;
                    }
                    let Some(nid) = RenderManager::next_queued_job_id(&list, settings.auto_next) else {
                        break;
                    };
                    if let Some(j) = list.iter_mut().find(|x| x.id == nid) {
                        RenderManager::refresh_from_nk(j);
                        let force_full = j.is_movie();
                        RenderManager::scan_disk_frames(j, force_full);
                        let rem: Vec<i64> = j
                            .frames
                            .iter()
                            .filter(|(_, r)| force_full || r.state == "queued" || r.state == "failed")
                            .map(|(&f, _)| f)
                            .collect();
                        j.chunks = RenderManager::build_chunks_for_job(j, &rem, j.chunk_size);
                        j.workers.clear();
                        j.state = RenderState::Rendering;
                        j.started_at = Some(
                            std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map(|d| d.as_secs_f64())
                                .unwrap_or(0.0),
                        );
                        j.ended_at = None;
                        promoted_ids.push(nid);
                    }
                }
            }
            if !promoted_ids.is_empty() {
                mgr.save_queue();
                emit_jobs_snapshot(&app, &mgr);
                // Lookahead Pre-Localize for the *following* queued shot in background
                if let Ok(list) = mgr.jobs.lock() {
                    if let Some(look_id) = RenderManager::next_queued_job_id(&list, true) {
                        if let Some(lj) = list.iter().find(|x| x.id == look_id && x.use_local_file_cache) {
                            let l_script = lj.script.clone();
                            let l_first = lj.first;
                            let l_last = lj.last;
                            let croot = match std::env::consts::OS {
                                "macos" => settings.local_cache_mac.clone(),
                                "linux" => settings.local_cache_linux.clone(),
                                _ => settings.local_cache_win.clone(),
                            };
                            let net_pref = settings.network_mount_prefixes.clone();
                            if !croot.is_empty() && !l_script.is_empty() {
                                std::thread::spawn(move || {
                                    let _ = pre_localize_script_reads(
                                        Path::new(&l_script),
                                        l_first,
                                        l_last,
                                        &croot,
                                        &net_pref,
                                    );
                                });
                            }
                        }
                    }
                }
                for nid in promoted_ids {
                    spawn_job_execution(
                        nid,
                        settings.clone(),
                        Arc::clone(&mgr),
                        Arc::clone(&gpu_shared),
                        Arc::clone(&th),
                        Arc::clone(&kitsu_session),
                        app.clone(),
                    );
                }
                return;
            }
        }

        // 3. If entire queue is idle now, restore Turbo & notify user
        let any_active = mgr
            .jobs
            .lock()
            .map(|list| list.iter().any(|j| j.state.is_active()))
            .unwrap_or(false);
        if !any_active {
            mgr.serialize_single.store(false, Ordering::Relaxed);
            if settings.turbo_enabled {
                let _ = restore_idle(450);
            }
            let _ = app.emit("queue-finished", ());
        }
    });
}

#[tauri::command]
async fn start_render_jobs(
    ids: Vec<String>,
    all_frames_again: bool,
    state: State<'_, AppState>,
    app: AppHandle,
) -> Result<usize, String> {
    let settings = state.settings.lock().map_err(|e| e.to_string())?.clone();
    let max_r = if state.manager.serialize_single.load(Ordering::Relaxed) {
        1
    } else {
        settings.max_renders.max(1) as usize
    };
    let mut jobs_to_run = Vec::new();
    let mut precheck_jobs: Vec<(String, Vec<(String, String)>, bool, bool, usize)> = Vec::new();
    {
        let mut jobs = state.manager.jobs.lock().map_err(|e| e.to_string())?;
        let running_cnt = jobs
            .iter()
            .filter(|j| {
                matches!(
                    j.state,
                    RenderState::Rendering | RenderState::Starting | RenderState::Finishing | RenderState::Paused
                )
            })
            .count();
        let mut slots = max_r.saturating_sub(running_cnt);
        for j in jobs.iter_mut() {
            if ids.contains(&j.id) && (j.state.is_startable() || j.state == RenderState::Waiting) {
                if slots > 0 {
                    RenderManager::refresh_from_nk(j);
                    let auto_match_nuke = settings
                        .extra
                        .get("auto_match_nuke_version")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(true);
                    if auto_match_nuke && Path::new(&j.script).is_file() {
                        let configured = collect_configured_nuke_exes(&settings);
                        let res = resolve_nuke_exe_for_script(Path::new(&j.script), &configured, &j.nuke_exe);
                        if !res.exe.is_empty() && res.exe != j.nuke_exe {
                            j.nuke_exe = res.exe;
                        }
                        if !res.note.is_empty() && j.logs.last().map(|l| l.as_str()) != Some(res.note.as_str()) {
                            j.logs.push(res.note);
                        }
                    }
                    let rerender_all = all_frames_again || j.state == RenderState::Done || j.is_movie();
                    let rem_est = if rerender_all {
                        j.frames_total.max(1)
                    } else {
                        j.frames
                            .values()
                            .filter(|r| r.state == "queued" || r.state == "failed")
                            .count()
                            .max(1)
                    };
                    j.state = RenderState::Starting;
                    if rerender_all && settings.clean_output_on_rerender {
                        j.logs.push("[Clean] Checking & cleaning old output files...".into());
                    }
                    precheck_jobs.push((j.id.clone(), j.outputs.clone(), rerender_all, j.is_movie(), rem_est));
                    slots -= 1;
                } else {
                    j.state = RenderState::Waiting;
                }
            }
        }
    }
    emit_jobs_snapshot(&app, &state.manager);

    // Run async pre-flight cleanup, movie lock check, and disk space guard outside the jobs mutex.
    let avg_fb_hint = engine::history::average_frame_bytes(&engine::history::load_history());
    for (jid, outputs, rerender_all, is_mov, rem_est) in precheck_jobs {
        let mode = settings.clean_output_mode.clone();
        let net_prefixes = settings.network_mount_prefixes.clone();
        let do_clean = rerender_all && settings.clean_output_on_rerender;
        let do_disk_guard = settings.disk_space_guard;
        let pre_res = tokio::task::spawn_blocking(move || -> Result<Option<engine::scheduler::CleanOutputReport>, String> {
            let clean_rep = if do_clean {
                Some(engine::scheduler::clean_job_outputs(&outputs, &mode, &net_prefixes)?)
            } else {
                engine::scheduler::check_output_file_not_locked(&outputs)?;
                None
            };
            if do_disk_guard {
                if let Some((_, first_out)) = outputs.first() {
                    let dc = engine::scheduler::check_disk_space_for_job(first_out, rem_est, is_mov, avg_fb_hint);
                    if !dc.ok {
                        return Err(dc.warning);
                    }
                }
            }
            Ok(clean_rep)
        })
        .await
        .map_err(|e| e.to_string())?;

        let mut jobs = state.manager.jobs.lock().map_err(|e| e.to_string())?;
        if let Some(j) = jobs.iter_mut().find(|x| x.id == jid) {
            match pre_res {
                Ok(clean_rep) => {
                    if let Some(rep) = clean_rep {
                        if rep.files_removed > 0 {
                            j.logs.push(format!(
                                "[Clean] Removed {} old file(s) ({:.2} MB) in {:.2}s [{}]",
                                rep.files_removed,
                                rep.bytes_freed as f64 / (1024.0 * 1024.0),
                                rep.elapsed_ms as f64 / 1000.0,
                                rep.mode_used
                            ));
                        }
                    }
                    RenderManager::scan_disk_frames(j, rerender_all);
                    let rem: Vec<i64> = j
                        .frames
                        .iter()
                        .filter(|(_, r)| rerender_all || r.state == "queued" || r.state == "failed")
                        .map(|(&f, _)| f)
                        .collect();
                    j.chunks = RenderManager::build_chunks_for_job(j, &rem, j.chunk_size);
                    j.workers.clear();
                    j.bottleneck_tag.clear();
                    j.state = RenderState::Rendering;
                    j.started_at = Some(
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_secs_f64())
                            .unwrap_or(0.0),
                    );
                    j.ended_at = None;
                    jobs_to_run.push(j.id.clone());
                }
                Err(err_msg) => {
                    j.state = RenderState::Failed;
                    j.error = err_msg.clone();
                    j.logs.push(format!("ERROR: {err_msg}"));
                }
            }
        }
    }
    state.manager.save_queue();
    let started = jobs_to_run.len();
    if started > 0 && settings.turbo_enabled {
        let pwr = settings.turbo_gpu_power;
        std::thread::spawn(move || {
            let _ = activate_turbo(pwr);
        });
    }
    for jid in jobs_to_run {
        spawn_job_execution(
            jid,
            settings.clone(),
            Arc::clone(&state.manager),
            Arc::clone(&state.gpu_shared),
            Arc::clone(&state.throttle),
            Arc::clone(&state.kitsu_session),
            app.clone(),
        );
    }
    emit_jobs_snapshot(&app, &state.manager);
    Ok(started)
}

#[tauri::command]
async fn pause_render_jobs(ids: Vec<String>, state: State<'_, AppState>, app: AppHandle) -> Result<(), String> {
    if let Ok(pf) = state.manager.pause_flags.lock() {
        for id in &ids {
            if let Some(flag) = pf.get(id) {
                let next = !flag.load(Ordering::Relaxed);
                flag.store(next, Ordering::Relaxed);
                if let Ok(mut jobs) = state.manager.jobs.lock() {
                    if let Some(j) = jobs.iter_mut().find(|x| &x.id == id) {
                        j.state = if next { RenderState::Paused } else { RenderState::Rendering };
                    }
                }
            }
        }
    }
    state.manager.save_queue();
    emit_jobs_snapshot(&app, &state.manager);
    Ok(())
}

#[tauri::command]
async fn stop_render_jobs(ids: Vec<String>, state: State<'_, AppState>, app: AppHandle) -> Result<(), String> {
    let mgr = Arc::clone(&state.manager);
    let ids_c = ids.clone();
    let _ = tokio::task::spawn_blocking(move || mgr.stop_and_kill_jobs(&ids_c)).await;
    if let Ok(mut jobs) = state.manager.jobs.lock() {
        for j in jobs.iter_mut() {
            if ids.contains(&j.id) && j.state.is_active() {
                j.state = RenderState::Stopped;
            }
        }
    }
    state.manager.save_queue();
    emit_jobs_snapshot(&app, &state.manager);
    Ok(())
}

#[tauri::command]
async fn check_job_frames(id: String, state: State<'_, AppState>, app: AppHandle) -> Result<usize, String> {
    let mut done_cnt = 0usize;
    {
        let mut jobs = state.manager.jobs.lock().map_err(|e| e.to_string())?;
        if let Some(j) = jobs.iter_mut().find(|x| x.id == id) {
            done_cnt = RenderManager::scan_disk_frames(j, false);
        }
    }
    state.manager.save_queue();
    emit_jobs_snapshot(&app, &state.manager);
    Ok(done_cnt)
}

#[tauri::command]
async fn check_job_pixels_cmd(
    id: String,
    state: State<'_, AppState>,
    app: AppHandle,
) -> Result<(usize, usize), String> {
    let mgr = Arc::clone(&state.manager);
    let res = tokio::task::spawn_blocking(move || {
        let mut job_clone = mgr
            .jobs
            .lock()
            .map_err(|e| e.to_string())?
            .iter()
            .find(|x| x.id == id)
            .cloned();
        let Some(ref mut j) = job_clone else {
            return Ok::<(usize, usize), String>((0, 0));
        };
        let counts = RenderManager::check_job_pixels(j);
        let mut jobs = mgr.jobs.lock().map_err(|e| e.to_string())?;
        if let Some(orig) = jobs.iter_mut().find(|x| x.id == id) {
            orig.frames = j.frames.clone();
        }
        Ok(counts)
    })
    .await
    .map_err(|e| e.to_string())??;
    emit_jobs_snapshot(&app, &state.manager);
    Ok(res)
}

#[tauri::command]
async fn delete_job_frames(
    id: String,
    frame_spec: String,
    state: State<'_, AppState>,
    app: AppHandle,
) -> Result<usize, String> {
    let mut deleted = 0usize;
    {
        let mut jobs = state.manager.jobs.lock().map_err(|e| e.to_string())?;
        if let Some(j) = jobs.iter_mut().find(|x| x.id == id) {
            let targets: Vec<i64> = if frame_spec.trim().is_empty() {
                j.frames.keys().copied().collect()
            } else {
                parse_frames(&frame_spec)
            };
            for f in targets {
                if let Some(rec) = j.frames.get_mut(&f) {
                    if Path::new(&rec.output_path).is_file() && fs::remove_file(&rec.output_path).is_ok() {
                        deleted += 1;
                    }
                    rec.state = "queued".into();
                    rec.size_bytes = 0;
                    rec.check_frames = "not on disk".into();
                }
            }
            j.frames_done = j.frames.values().filter(|r| r.state == "done" || r.state == "skipped").count();
            if j.state == RenderState::Done && deleted > 0 {
                j.state = RenderState::Ready;
            }
        }
    }
    state.manager.save_queue();
    emit_jobs_snapshot(&app, &state.manager);
    Ok(deleted)
}

#[tauri::command]
async fn move_job_card(id: String, delta: i32, state: State<'_, AppState>, app: AppHandle) -> Result<(), String> {
    {
        let mut jobs = state.manager.jobs.lock().map_err(|e| e.to_string())?;
        if let Some(idx) = jobs.iter().position(|x| x.id == id) {
            let new_idx = (idx as i32 + delta).clamp(0, (jobs.len() as i32 - 1).max(0)) as usize;
            if new_idx != idx {
                jobs.swap(idx, new_idx);
                for (i, j) in jobs.iter_mut().enumerate() {
                    j.number = i + 1;
                }
            }
        }
    }
    state.manager.save_queue();
    emit_jobs_snapshot(&app, &state.manager);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
async fn update_job_params(
    id: String,
    workers_target: u32,
    threads: u32,
    ram_gb: u32,
    chunk_size: usize,
    range_text: String,
    slate: bool,
    state: State<'_, AppState>,
    app: AppHandle,
) -> Result<(), String> {
    {
        let mut jobs = state.manager.jobs.lock().map_err(|e| e.to_string())?;
        if let Some(j) = jobs.iter_mut().find(|x| x.id == id) {
            j.workers_target = workers_target.max(1);
            j.threads = threads.max(1);
            j.ram_gb = ram_gb.max(1);
            j.chunk_size = chunk_size.max(1);
            j.slate = slate;
            if !range_text.trim().is_empty() && range_text != j.range_text && !j.state.is_active() {
                j.range_text = range_text;
                RenderManager::init_frames_and_chunks(j);
            }
        }
    }
    state.manager.save_queue();
    emit_jobs_snapshot(&app, &state.manager);
    Ok(())
}

#[tauri::command]
async fn remove_jobs(ids: Vec<String>, state: State<'_, AppState>, app: AppHandle) -> Result<(), String> {
    let mgr = Arc::clone(&state.manager);
    let ids_c = ids.clone();
    let _ = tokio::task::spawn_blocking(move || mgr.stop_and_kill_jobs(&ids_c)).await;
    if let Ok(mut sf) = state.manager.stop_flags.lock() {
        for id in &ids {
            sf.remove(id);
        }
    }
    if let Ok(mut pf) = state.manager.pause_flags.lock() {
        for id in &ids {
            pf.remove(id);
        }
    }
    {
        let mut jobs = state.manager.jobs.lock().map_err(|e| e.to_string())?;
        jobs.retain(|j| !ids.contains(&j.id));
        for (i, j) in jobs.iter_mut().enumerate() {
            j.number = i + 1;
        }
    }
    state.manager.save_queue();
    emit_jobs_snapshot(&app, &state.manager);
    Ok(())
}

#[tauri::command]
async fn batch_scan_folders(roots: Vec<String>, search: String) -> Result<Vec<GroupedShotRow>, String> {
    tokio::task::spawn_blocking(move || {
        let items = scan_nk_folders(&roots);
        let mut grouped = group_latest_versions(items);
        if !search.trim().is_empty() {
            grouped.retain(|g| matches_search_query(&format!("{} {}", g.shot, g.selected_path), &search));
        }
        grouped
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
async fn preview_exr_frame(
    path: String,
    exposure_ev: f32,
    color_space: String,
    lut_path: String,
    lut_strength: f32,
    channel: Option<String>,
    state: State<'_, AppState>,
) -> Result<tauri::ipc::Response, String> {
    let planar_cache = Arc::clone(&state.preview_planar_cache);
    let lut_cache = Arc::clone(&state.lut_cache);
    tokio::task::spawn_blocking(move || {
        let p = Path::new(&path);
        let pkey = (path.clone(), file_mtime_secs(p));
        let cached_planar = planar_cache.lock().ok().and_then(|mut cache| {
            let pos = cache.iter().position(|(k, _)| k == &pkey)?;
            let entry = cache.remove(pos);
            let val = Arc::clone(&entry.1);
            cache.push(entry);
            Some(val)
        });
        let planar = match cached_planar {
            Some(v) => v,
            None => {
                let decoded = Arc::new(decode_exr_planar(p, 1280)?);
                if let Ok(mut cache) = planar_cache.lock() {
                    if cache.len() >= 8 {
                        cache.remove(0);
                    }
                    cache.push((pkey, Arc::clone(&decoded)));
                }
                decoded
            }
        };

        let lut = if !lut_path.trim().is_empty() && Path::new(&lut_path).is_file() {
            let lp = Path::new(&lut_path);
            let lkey = (lut_path.clone(), file_mtime_secs(lp));
            let cached_lut = lut_cache.lock().ok().and_then(|mut cache| {
                let pos = cache.iter().position(|(k, _)| k == &lkey)?;
                let entry = cache.remove(pos);
                let val = Arc::clone(&entry.1);
                cache.push(entry);
                Some(val)
            });
            match cached_lut {
                Some(v) => Some(v),
                None => match load_cube_lut(lp) {
                    Ok(loaded) => {
                        let arc = Arc::new(loaded);
                        if let Ok(mut cache) = lut_cache.lock() {
                            if cache.len() >= 4 {
                                cache.remove(0);
                            }
                            cache.push((lkey, Arc::clone(&arc)));
                        }
                        Some(arc)
                    }
                    Err(_) => None,
                },
            }
        } else {
            None
        };

        let ch = channel.as_deref().unwrap_or("rgb");
        let rgba = grade_to_rgba8_channel(&planar, exposure_ev, &color_space, lut.as_deref(), lut_strength, ch);
        let mut payload = Vec::with_capacity(8 + rgba.len());
        payload.extend_from_slice(&(planar.width as u32).to_le_bytes());
        payload.extend_from_slice(&(planar.height as u32).to_le_bytes());
        payload.extend_from_slice(&rgba);
        Ok(tauri::ipc::Response::new(payload))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn open_path_in_os(path: String) -> Result<(), String> {
    #[cfg(windows)]
    let normalized = path.trim().replace('/', "\\");
    #[cfg(not(windows))]
    let normalized = path.trim().to_string();

    let p = Path::new(&normalized);
    let target = if p.is_file() && normalized.to_ascii_lowercase().ends_with(".pdf") {
        p.to_path_buf()
    } else if p.is_dir() {
        p.to_path_buf()
    } else {
        let mut cur = if p.is_file()
            || p.extension().is_some()
            || normalized.contains('#')
            || normalized.contains('%')
        {
            p.parent().unwrap_or(p).to_path_buf()
        } else {
            p.to_path_buf()
        };
        while !cur.exists() {
            match cur.parent() {
                Some(parent) if !parent.as_os_str().is_empty() => cur = parent.to_path_buf(),
                _ => break,
            }
        }
        cur
    };
    #[cfg(windows)]
    {
        silent("explorer").arg(&target).spawn().map_err(|e| e.to_string())?;
    }
    #[cfg(target_os = "macos")]
    {
        silent("open").arg(&target).spawn().map_err(|e| e.to_string())?;
    }
    #[cfg(target_os = "linux")]
    {
        silent("xdg-open").arg(&target).spawn().map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
async fn open_in_openrv(sources: Vec<String>, state: State<'_, AppState>) -> Result<(), String> {
    let rv_exe = {
        let s = state.settings.lock().map_err(|e| e.to_string())?;
        if !s.openrv_executable.trim().is_empty() {
            s.openrv_executable.clone()
        } else {
            discover_openrv().into_iter().next().unwrap_or_default()
        }
    };
    if rv_exe.is_empty() || !Path::new(&rv_exe).is_file() {
        return Err("OpenRV executable not configured or not found in Settings.".into());
    }
    let mut cmd = silent(&rv_exe);
    for src in sources {
        cmd.arg(src);
    }
    cmd.spawn().map_err(|e| format!("launch OpenRV failed: {e}"))?;
    Ok(())
}

#[tauri::command]
async fn save_preset(name: String, data: Value) -> Result<Value, String> {
    let mut all = load_presets_json();
    if let Some(obj) = all.as_object_mut() {
        obj.insert(name, data);
    }
    let txt = serde_json::to_string_pretty(&all).map_err(|e| e.to_string())?;
    fs::write(presets_file(), txt).map_err(|e| e.to_string())?;
    Ok(all)
}

#[tauri::command]
async fn delete_preset(name: String) -> Result<Value, String> {
    let mut all = load_presets_json();
    if let Some(obj) = all.as_object_mut() {
        obj.remove(&name);
    }
    let txt = serde_json::to_string_pretty(&all).map_err(|e| e.to_string())?;
    fs::write(presets_file(), txt).map_err(|e| e.to_string())?;
    Ok(all)
}

#[tauri::command]
async fn heal_local_cache(
    net_pattern: String,
    first: i64,
    last: i64,
    cache_root: String,
) -> Result<(usize, usize), String> {
    tokio::task::spawn_blocking(move || pre_localize_and_heal(&net_pattern, first, last, &cache_root, true))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn get_hardware_telemetry(state: State<'_, AppState>) -> Result<HardwareSnapshot, String> {
    state.latest_hw.lock().map(|g| g.clone()).map_err(|e| e.to_string())
}

#[tauri::command]
async fn apply_turbo_now(power_w: u32) -> Result<Vec<String>, String> {
    tokio::task::spawn_blocking(move || activate_turbo(power_w))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn restore_turbo_idle() -> Result<Vec<String>, String> {
    tokio::task::spawn_blocking(|| restore_idle(450))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn get_smart_hw_plan(nk_path: String, state: State<'_, AppState>) -> Result<SmartHwPlan, String> {
    let snap = state.latest_hw.lock().map_err(|e| e.to_string())?.clone();
    let text = fs::read_to_string(&nk_path).unwrap_or_default();
    Ok(compute_smart_hw_plan(
        &text,
        snap.core_pcts.len().max(num_cpus_fallback()) as u32,
        snap.ram_total_gb.max(32.0),
        (snap.vram_total_mb / 1024.0).max(8.0),
    ))
}

#[tauri::command]
async fn get_kitsu_filter_options(project_id: String, state: State<'_, AppState>) -> Result<KitsuFilterOptions, String> {
    let mut sess = state.kitsu_session.lock().await.clone();
    if sess.is_none() {
        sess = probe_sso_session().await;
        if let Some(ref s) = sess {
            *state.kitsu_session.lock().await = Some(s.clone());
        }
    }
    let s = sess.ok_or("Not logged in to Kitsu (open KITSU DOCKER or login in Settings).")?;
    fetch_kitsu_filter_options(s, &project_id).await
}

#[tauri::command]
async fn query_kitsu_filtered_shots(
    project_id: String,
    task_type_id: String,
    status_ids: Vec<String>,
    person_id: String,
    state: State<'_, AppState>,
) -> Result<Vec<String>, String> {
    let sess = state.kitsu_session.lock().await.clone().ok_or("Not logged in to Kitsu.")?;
    query_kitsu_shot_names(sess, &project_id, &task_type_id, &status_ids, &person_id).await
}

#[tauri::command]
async fn test_kitsu_auto_update(
    script_path: String,
    output_path: String,
    state: State<'_, AppState>,
) -> Result<String, String> {
    let settings = state.settings.lock().map_err(|e| e.to_string())?.clone();
    let mut sess = state.kitsu_session.lock().await.clone();
    if sess.is_none() {
        sess = probe_sso_session().await;
    }
    auto_update_kitsu_after_render(sess, &settings, &script_path, &output_path).await
}

#[tauri::command]
async fn export_review_mp4(
    pattern: String,
    first: i64,
    out_mp4: String,
    fps: f64,
) -> Result<String, String> {
    let ffmpeg = find_ffmpeg().ok_or("ffmpeg not found")?;
    let norm_in = pattern.replace('\\', "/");
    let norm_out = out_mp4.replace('\\', "/");
    tokio::task::spawn_blocking(move || {
        let mut cmd = silent(&ffmpeg);
        cmd.args([
            "-y",
            "-framerate",
            &format!("{:.2}", fps.max(1.0)),
            "-start_number",
            &first.to_string(),
            "-i",
            &norm_in,
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-crf",
            "18",
            &norm_out,
        ]);
        let st = cmd.status().map_err(|e| format!("ffmpeg failed: {e}"))?;
        if st.success() {
            Ok(norm_out)
        } else {
            Err(format!("ffmpeg exited with {st}"))
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn detect_live_nuke() -> Result<Vec<LiveNukeSession>, String> {
    let (mut list, os_res) = tokio::join!(
        probe_tier1_bridges(),
        tokio::task::spawn_blocking(detect_os_nuke_sessions)
    );
    let seen_pids: std::collections::HashSet<u32> = list
        .iter()
        .map(|s| s.pid)
        .filter(|&p| p > 0)
        .collect();
    if let Ok(os_list) = os_res {
        for s in os_list {
            if s.pid == 0 || !seen_pids.contains(&s.pid) {
                list.push(s);
            }
        }
    }
    Ok(list)
}

#[tauri::command]
async fn install_nuke_live_hook() -> Result<String, String> {
    tokio::task::spawn_blocking(install_nuke_hook)
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn pre_localize_job_reads(
    script_path: String,
    first: i64,
    last: i64,
    state: State<'_, AppState>,
) -> Result<(usize, usize), String> {
    let (cache_win, net_pref) = {
        let s = state.settings.lock().map_err(|e| e.to_string())?;
        (s.local_cache_win.clone(), s.network_mount_prefixes.clone())
    };
    tokio::task::spawn_blocking(move || {
        pre_localize_script_reads(Path::new(&script_path), first, last, &cache_win, &net_pref)
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
async fn set_builtin_slave(enabled: bool, idle_only: bool, state: State<'_, AppState>) -> Result<(), String> {
    state.slave_active.store(enabled, Ordering::Relaxed);
    state.slave_idle_only.store(idle_only, Ordering::Relaxed);
    Ok(())
}

#[tauri::command]
async fn install_farm_slave_service() -> Result<String, String> {
    tokio::task::spawn_blocking(install_slave_service)
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn scan_farm_lan() -> Result<Vec<FarmNodeInfo>, String> {
    tokio::task::spawn_blocking(|| {
        let mut nodes = scan_lan_udp(500);
        if nodes.is_empty() {
            nodes.push(collect_node_profile(8792));
        }
        nodes
    })
    .await
    .map_err(|e| e.to_string())
}

#[derive(serde::Deserialize, Serialize)]
pub struct PublishShotItem {
    pub shot_name: String,
    pub output_dir: String,
    pub shot_dir: String,
    pub frames: Option<i64>,
}

fn find_dkt_dir(saved_dir: &str) -> Option<std::path::PathBuf> {
    let mut cands = Vec::new();
    if !saved_dir.trim().is_empty() {
        cands.push(std::path::PathBuf::from(saved_dir.trim()));
    }
    if let Some(parent) = app_root().parent() {
        cands.push(parent.join("Kitsu-Data-tools2.0"));
    }
    if let Some(home) = dirs::home_dir() {
        cands.push(home.join(".nuke").join("nuke").join("apps").join("VIBE_CODE").join("Kitsu-Data-tools2.0"));
    }
    cands.into_iter().find(|p| p.is_dir())
}

fn try_send_dkt_ipc(port_files: &[std::path::PathBuf], payload_line: &str) -> bool {
    use std::io::Write;
    use std::net::{SocketAddr, TcpStream};
    for pf in port_files {
        let Ok(raw) = fs::read_to_string(pf) else { continue };
        let Ok(val) = serde_json::from_str::<Value>(&raw) else { continue };
        let Some(port) = val.get("port").and_then(|v| v.as_u64()) else { continue };
        if port == 0 {
            continue;
        }
        let addr: SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
        if let Ok(mut stream) = TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(1200)) {
            let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(2)));
            if stream.write_all(payload_line.as_bytes()).is_ok() {
                let _ = stream.flush();
                return true;
            }
        }
    }
    false
}

#[tauri::command]
async fn publish_to_kitsu_tools(shots: Vec<PublishShotItem>, state: State<'_, AppState>) -> Result<String, String> {
    if shots.is_empty() {
        return Err("No shots selected to publish.".into());
    }
    let saved_dir = state.settings.lock().map_err(|e| e.to_string())?.kitsu_tools_dir.clone();
    let dkt_dir = find_dkt_dir(&saved_dir);
    let mut port_files = Vec::new();
    if let Some(appdata) = dirs::data_dir() {
        port_files.push(appdata.join("Data Kitsu Tools").join(".ipc_port.json"));
    }
    if let Some(ref d) = dkt_dir {
        port_files.push(d.join(".ipc_port.json"));
    }
    let payload_line = format!(
        "{}\n",
        serde_json::json!({ "action": "add_shots", "shots": shots })
    );
    let count = shots.len();

    tokio::task::spawn_blocking(move || {
        if try_send_dkt_ipc(&port_files, &payload_line) {
            return Ok(format!("Sent {count} shot(s) directly to Data Kitsu Tools."));
        }
        let Some(dir) = dkt_dir else {
            return Err("Data Kitsu Tools folder not found. Configure it in Settings.".into());
        };
        let exe_cands = [
            dir.join("rust").join("target").join("release").join("DataKitsuTools.exe"),
            dir.join("DataKitsuTools.exe"),
        ];
        let mut launched = false;
        if let Some(exe) = exe_cands.into_iter().find(|p| p.is_file()) {
            launched = silent(&exe).spawn().is_ok();
        }
        if !launched {
            let py = dir.join("data_kitsu_tools.py");
            let json_path = queue_file().with_file_name("publish_handoff.json");
            let _ = fs::write(&json_path, serde_json::json!({ "shots": shots }).to_string());
            if py.is_file() {
                let _ = silent("pythonw").arg(&py).arg("--add-shots").arg(&json_path).spawn();
                return Ok(format!("Launched Data Kitsu Tools with {count} shot(s)."));
            }
            return Err("Could not launch DataKitsuTools.exe or data_kitsu_tools.py".into());
        }
        for _ in 0..24 {
            std::thread::sleep(std::time::Duration::from_millis(250));
            if try_send_dkt_ipc(&port_files, &payload_line) {
                return Ok(format!("Launched Data Kitsu Tools and added {count} shot(s)."));
            }
        }
        Ok(format!("Launched Data Kitsu Tools (IPC timeout waiting for port; {count} shot(s) saved)."))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn get_changelog_text() -> Result<String, String> {
    let root = app_root();
    if let Ok(md) = fs::read_to_string(root.join("README.md")) {
        if let Some(idx) = md.find("## My Modification update") {
            let sub = &md[idx..];
            let end = sub.find("\n## License").unwrap_or(sub.len());
            return Ok(sub[..end].to_string());
        }
    }
    fs::read_to_string(root.join("CHANGELOG.md")).map_err(|e| e.to_string())
}

#[tauri::command]
async fn test_notify(state: State<'_, AppState>) -> Result<(), String> {
    let s = state.settings.lock().map_err(|e| e.to_string())?.clone();
    let tg_tok = s.extra.get("telegram_bot_token").and_then(|v| v.as_str()).unwrap_or("");
    let tg_chat = s.extra.get("telegram_chat_id").and_then(|v| v.as_str()).unwrap_or("");
    let dc = s.extra.get("discord_webhook_url").and_then(|v| v.as_str()).unwrap_or("");
    send_notification(tg_tok, tg_chat, dc, "RENDER+ 3.00 notification test OK").await;
    Ok(())
}

#[tauri::command]
async fn set_always_on_top(on_top: bool, window: Window) -> Result<(), String> {
    window.set_always_on_top(on_top).map_err(|e| e.to_string())
}

#[tauri::command]
async fn set_compact_mode(compact: bool, window: Window) -> Result<(), String> {
    let target_w: f64 = if compact { 640.0 } else { 1480.0 };
    if let Ok(size) = window.inner_size() {
        let scale = window.scale_factor().unwrap_or(1.0);
        let h_logical = (size.height as f64 / scale).max(700.0);
        window
            .set_size(tauri::LogicalSize::new(target_w, h_logical))
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
async fn browse_file_or_folder(folder: bool) -> Result<Option<String>, String> {
    tokio::task::spawn_blocking(move || {
        let picked = if folder {
            rfd::FileDialog::new().pick_folder()
        } else {
            rfd::FileDialog::new()
                .add_filter("Nuke Script", &["nk", "nknc", "nkind"])
                .pick_file()
        };
        picked.map(|p| p.to_string_lossy().replace('\\', "/"))
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
async fn browse_nuke_executable() -> Result<Option<String>, String> {
    tokio::task::spawn_blocking(move || {
        #[cfg(target_os = "windows")]
        let picked = rfd::FileDialog::new()
            .add_filter("Nuke Executable", &["exe"])
            .pick_file();
        #[cfg(target_os = "macos")]
        let picked = rfd::FileDialog::new()
            .add_filter("Nuke Application", &["app"])
            .pick_file()
            .or_else(|| rfd::FileDialog::new().pick_folder());
        #[cfg(target_os = "linux")]
        let picked = rfd::FileDialog::new().pick_file();

        picked.map(|p| {
            #[cfg(target_os = "macos")]
            {
                let s = p.to_string_lossy().to_string();
                if s.ends_with(".app") {
                    let macos_dir = p.join("Contents").join("MacOS");
                    if let Ok(entries) = fs::read_dir(&macos_dir) {
                        for entry in entries.flatten() {
                            let name = entry.file_name().to_string_lossy().to_string();
                            if name.starts_with("Nuke") && entry.path().is_file() {
                                return entry.path().to_string_lossy().to_string();
                            }
                        }
                    }
                }
                return s;
            }
            #[cfg(not(target_os = "macos"))]
            p.to_string_lossy().replace('\\', "/")
        })
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
async fn detect_nuke_major(path: String) -> Result<Option<u32>, String> {
    Ok(nuke_major_version(&path))
}

#[tauri::command]
async fn expand_output_frame(pattern: String, frame: i64) -> Result<String, String> {
    Ok(expand_frame_path(&pattern, frame, "main"))
}

#[tauri::command]
async fn appvault_check_update() -> Result<UpdateCheckResult, String> {
    Ok(check_for_update("RenderPlus", env!("CARGO_PKG_VERSION")).await)
}

#[tauri::command]
async fn appvault_download_update(
    version: String,
    filename: String,
    expected_sha256: String,
) -> Result<String, String> {
    download_verified_update("RenderPlus", &version, &filename, &expected_sha256).await
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let settings = fs::read_to_string(settings_file())
        .map(|s| Settings::from_json(&s))
        .unwrap_or_default();
    let session = fs::read_to_string(session_file())
        .map(|s| SessionState::from_json(&s))
        .unwrap_or_default();
    let manager = Arc::new(RenderManager::new());
    manager.load_queue();
    let latest_hw = Arc::new(Mutex::new(HardwareSnapshot::default()));
    let slave_active = Arc::new(AtomicBool::new(false));
    let slave_idle_only = Arc::new(AtomicBool::new(false));
    let web_mon_init = settings
        .extra
        .get("web_monitor_enabled")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let web_monitor_active = Arc::new(AtomicBool::new(web_mon_init));
    let slave_port = settings.farm_slave_port;
    let web_mon_port = settings.web_monitor_port;

    let mgr_bg = Arc::clone(&manager);
    let mgr_mon = Arc::clone(&manager);
    let mgr_bridge = Arc::clone(&manager);
    let hw_bg = Arc::clone(&latest_hw);
    let hw_bridge = Arc::clone(&latest_hw);
    let settings_arc = Arc::new(Mutex::new(settings));
    let settings_bridge = Arc::clone(&settings_arc);
    let throttle_arc = Arc::new(Throttle::new());
    let throttle_bridge = Arc::clone(&throttle_arc);
    let kitsu_arc = Arc::new(tokio::sync::Mutex::new(None));
    let kitsu_bridge = Arc::clone(&kitsu_arc);
    let bridge_instance_id = Arc::new(Mutex::new(None));
    let bridge_iid_setup = Arc::clone(&bridge_instance_id);
    let sa_setup = Arc::clone(&slave_active);
    let si_setup = Arc::clone(&slave_idle_only);
    let wm_setup = Arc::clone(&web_monitor_active);
    let gpu_shared = Arc::new(Mutex::new(GpuMetrics::default()));
    let gpu_bg = Arc::clone(&gpu_shared);
    let gpu_bridge = Arc::clone(&gpu_shared);

    tauri::Builder::default()
        .manage(AppState {
            settings: settings_arc,
            session: Mutex::new(session.clone()),
            manager,
            throttle: throttle_arc,
            kitsu_session: kitsu_arc,
            latest_hw,
            gpu_shared,
            bridge_instance_id,
            slave_active,
            slave_idle_only,
            web_monitor_active,
            preview_planar_cache: Arc::new(Mutex::new(Vec::new())),
            lut_cache: Arc::new(Mutex::new(Vec::new())),
        })
        .setup(move |app| {
            start_theme_watcher(app.handle().clone());
            spawn_slave_beacon_and_server(slave_port, sa_setup, si_setup);
            spawn_mobile_web_monitor(web_mon_port, mgr_mon, wm_setup);

            // PersonalAgent authenticated localhost HTTP bridge (127.0.0.1:0 ephemeral).
            let app_br_q = app.handle().clone();
            let mgr_br_q = Arc::clone(&mgr_bridge);
            let app_br_s = app.handle().clone();
            let mgr_br_s = Arc::clone(&mgr_bridge);
            let set_br_s = Arc::clone(&settings_bridge);
            let gpu_br_s = Arc::clone(&gpu_bridge);
            let th_br_s = Arc::clone(&throttle_bridge);
            let ks_br_s = Arc::clone(&kitsu_bridge);
            let bridge_ctx = Arc::new(AgentBridgeContext {
                manager: mgr_bridge,
                settings: settings_bridge,
                latest_hw: hw_bridge,
                on_queue_changed: Arc::new(move || {
                    emit_jobs_snapshot(&app_br_q, &mgr_br_q);
                }),
                on_submit_job: Arc::new(move |jid| {
                    let s = set_br_s.lock().map(|g| g.clone()).unwrap_or_default();
                    spawn_job_execution(
                        jid,
                        s,
                        Arc::clone(&mgr_br_s),
                        Arc::clone(&gpu_br_s),
                        Arc::clone(&th_br_s),
                        Arc::clone(&ks_br_s),
                        app_br_s.clone(),
                    );
                }),
                agent_home: resolve_agent_home(),
                token_override: None,
                idempotency_cache: Mutex::new(std::collections::HashMap::new()),
            });
            let bridge_port: u16 = std::env::var("JKRENDER_BRIDGE_PORT")
                .ok()
                .and_then(|v| v.trim().parse::<u16>().ok())
                .unwrap_or(0);
            tauri::async_runtime::spawn(async move {
                if let Ok((iid, _port, _handle)) = start_agent_bridge(bridge_ctx, bridge_port).await {
                    if let Ok(mut g) = bridge_iid_setup.lock() {
                        *g = Some(iid);
                    }
                }
            });
            if let Some(win) = app.get_webview_window("main") {
                if let (Some(w), Some(h)) = (session.win_w, session.win_h) {
                    let _ = win.set_size(PhysicalSize::new(w.max(960), h.max(640)));
                }
                if let (Some(x), Some(y)) = (session.win_x, session.win_y) {
                    let _ = win.set_position(PhysicalPosition::new(x, y));
                }
                if session.win_max {
                    let _ = win.maximize();
                }
                if session.always_on_top {
                    let _ = win.set_always_on_top(true);
                }
            }
            let app_t = app.handle().clone();
            spawn_gpu_stream(Arc::clone(&gpu_bg));
            std::thread::spawn(move || {
                let mut sys = System::new_all();
                let mut nets = Networks::new_with_refreshed_list();
                let mut disks = Disks::new_with_refreshed_list();
                let mut heavy_mov_gpu_streak = 0u32;
                loop {
                    std::thread::sleep(std::time::Duration::from_secs(1));
                    let pids = mgr_bg.all_worker_pids();
                    let (snap, wstats) = sample_hardware_fast(&mut sys, &mut nets, &mut disks, &gpu_bg, &pids, 1.0);
                    mgr_bg.update_worker_metrics(&wstats, snap.gpu_pct, snap.vram_used_mb / 1024.0);
                    if let Ok(mut g) = hw_bg.lock() {
                        *g = snap.clone();
                    }
                    let active_snap: Vec<(String, bool, usize, usize)> = mgr_bg
                        .jobs
                        .lock()
                        .map(|list| {
                            list.iter()
                                .filter(|j| j.state == RenderState::Rendering)
                                .map(|j| (j.id.clone(), j.is_movie(), j.frames_done, j.frames_total))
                                .collect()
                        })
                        .unwrap_or_default();
                    let has_mov = active_snap.iter().any(|(_, m, _, _)| *m);
                    let slow_cnt = active_snap
                        .iter()
                        .filter(|(_, _, d, t)| (*d as f64) / ((*t).max(1) as f64) < 0.10)
                        .count();
                    if active_snap.len() >= 2 && has_mov && snap.gpu_pct >= 98.0 && slow_cnt >= 2 {
                        heavy_mov_gpu_streak = heavy_mov_gpu_streak.saturating_add(1);
                    } else {
                        heavy_mov_gpu_streak = 0;
                    }
                    if let Some(victim_id) =
                        should_yield_heavy_concurrent_movie(snap.gpu_pct, heavy_mov_gpu_streak, &active_snap)
                    {
                        heavy_mov_gpu_streak = 0;
                        mgr_bg.yield_job_to_waiting(
                            &victim_id,
                            &format!(
                                "[GPU Guard] GPU {:.0}% for 30s with 2+ heavy shots <10% -> yielded shot to Waiting (1 shot at a time)",
                                snap.gpu_pct
                            ),
                        );
                        emit_jobs_snapshot(&app_t, &mgr_bg);
                    }
                    let _ = app_t.emit("hw-telemetry", &snap);
                }
            });
            Ok(())
        })
        .on_window_event(|win, event| {
            if let WindowEvent::CloseRequested { .. } = event {
                let app = win.app_handle();
                if let Some(st) = app.try_state::<AppState>() {
                    if let Some(iid) = st.bridge_instance_id.lock().ok().and_then(|mut g| g.take()) {
                        let home = resolve_agent_home();
                        unregister_instance_from_disk(&home, &iid);
                        let agent_url = resolve_personal_agent_url(&home);
                        let token = load_bridge_token(&home);
                        tauri::async_runtime::spawn(async move {
                            notify_agent_unregister(&agent_url, &token, &iid).await;
                        });
                    }
                    st.manager.save_queue();
                    if let Ok(s) = st.settings.lock() {
                        let _ = atomic_write_string(&settings_file(), &s.to_json());
                    }
                    if let Ok(mut sess) = st.session.lock() {
                        if let Ok(sz) = win.outer_size() {
                            sess.win_w = Some(sz.width);
                            sess.win_h = Some(sz.height);
                        }
                        if let Ok(pos) = win.outer_position() {
                            sess.win_x = Some(pos.x);
                            sess.win_y = Some(pos.y);
                        }
                        sess.win_max = win.is_maximized().unwrap_or(false);
                        let _ = atomic_write_string(&session_file(), &sess.to_json());
                    }
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_initial_state,
            save_settings,
            save_session_state,
            reset_settings_defaults,
            auto_detect_nuke,
            auto_detect_openrv,
            kitsu_login_manual,
            kitsu_logout,
            kitsu_list_projects,
            kitsu_set_active_project,
            kitsu_list_task_statuses,
            inspect_nk_script,
            run_preflight,
            autofix_write_path,
            add_job_from_script,
            start_render_jobs,
            pause_render_jobs,
            stop_render_jobs,
            check_job_frames,
            check_job_pixels_cmd,
            delete_job_frames,
            move_job_card,
            update_job_params,
            remove_jobs,
            batch_scan_folders,
            preview_exr_frame,
            open_path_in_os,
            open_in_openrv,
            save_preset,
            delete_preset,
            heal_local_cache,
            get_hardware_telemetry,
            apply_turbo_now,
            restore_turbo_idle,
            get_smart_hw_plan,
            get_kitsu_filter_options,
            query_kitsu_filtered_shots,
            test_kitsu_auto_update,
            export_review_mp4,
            detect_live_nuke,
            install_nuke_live_hook,
            scan_farm_lan,
            set_builtin_slave,
            install_farm_slave_service,
            pre_localize_job_reads,
            publish_to_kitsu_tools,
            get_changelog_text,
            test_notify,
            set_always_on_top,
            set_compact_mode,
            browse_file_or_folder,
            browse_nuke_executable,
            detect_nuke_major,
            expand_output_frame,
            appvault_check_update,
            appvault_download_update,
        ])
        .run(tauri::generate_context!())
        .expect("error while running RENDER+");
}
