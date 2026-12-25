//! Render Queue Manager, `.nk` Auto-Refresh, Dynamic Chunking, Multi-Worker Pool & Silent Worker IPC.
use crate::core::models::{RenderState, Settings};
use crate::core::paths::{app_root, atomic_write_string, nuke_major_version, queue_file};
use crate::core::process::silent;
use crate::engine::exr_color_qc::{decode_exr_planar, run_pixel_qc};
use crate::engine::frame_spec::{expand_frame_path, frame_exists_nonempty, parse_frames};
use crate::engine::nk_parser::parse_nk_file;
use chrono::{DateTime, Local};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// Extract the `TRD ` / `JKR ` payload even if Nuke progress dots (`.9`) precede it on the same line.
pub fn extract_protocol_cmd(line: &str) -> Option<&str> {
    let idx = line.find("TRD ").or_else(|| line.find("JKR "))?;
    Some(&line[idx + 4..])
}

/// Filter noisy Nuke stdout lines, keeping clean `Writing ... took ...` & diagnostics.
pub fn clean_worker_log_line(line: &str) -> Option<String> {
    if extract_protocol_cmd(line).is_some() {
        return None;
    }
    let t = line.trim();
    if t.is_empty() {
        return None;
    }
    if t.starts_with('.') && t.chars().all(|c| c.is_ascii_digit() || c == '.' || c.is_ascii_whitespace()) {
        return None;
    }
    if t.starts_with("Total render time:") {
        return None;
    }
    if let Some(widx) = t.find("Writing ") {
        let prefix = &t[..widx];
        if !prefix.is_empty() && prefix.chars().all(|c| c.is_ascii_digit() || c == '.') {
            return Some(t[widx..].to_string());
        }
    }
    Some(t.to_string())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FrameRecord {
    pub frame: i64,
    pub state: String,
    pub chunk: String,
    pub worker: String,
    pub secs: Option<f64>,
    pub size_bytes: u64,
    pub check_frames: String,
    pub check_pixels: String,
    pub output_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChunkInfo {
    pub id: u32,
    pub label: String,
    pub frames: Vec<i64>,
    pub range_text: String,
    pub state: String,
    pub worker: String,
    pub done_count: usize,
    pub attempts: u32,
    pub elapsed_secs: f64,
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerSegment {
    pub kind: String,
    pub label: String,
    pub start: f64,
    pub end: Option<f64>,
    pub state: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerRecord {
    pub wid: String,
    pub pid: u32,
    pub script_name: String,
    pub state: String,
    pub chunk: String,
    pub frame: Option<i64>,
    pub cpu_pct: f32,
    pub ram_gb: f64,
    pub cache_str: String,
    pub gpu_pct: f32,
    pub vram_gb: f64,
    pub frames_done: usize,
    pub avg_frame_secs: Option<f64>,
    pub last_frame_secs: Option<f64>,
    pub load_secs: Option<f64>,
    pub started_at: f64,
    pub segments: Vec<WorkerSegment>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RenderJobState {
    pub id: String,
    pub number: usize,
    pub name: String,
    pub script: String,
    pub snapshot: String,
    pub nuke_exe: String,
    pub range_text: String,
    pub first: i64,
    pub last: i64,
    pub slate: bool,
    pub use_nukex: bool,
    pub use_gpu: bool,
    pub proxy_mode: bool,
    pub use_local_file_cache: bool,
    pub auto_update_localization: bool,
    pub workers_target: u32,
    pub threads: u32,
    pub ram_gb: u32,
    pub chunk_size: usize,
    pub state: RenderState,
    pub picked: bool,
    pub depends_on: Option<String>,
    pub outputs: Vec<(String, String)>,
    pub frames_done: usize,
    pub frames_total: usize,
    pub frames: BTreeMap<i64, FrameRecord>,
    pub chunks: Vec<ChunkInfo>,
    pub workers: Vec<WorkerRecord>,
    pub logs: Vec<String>,
    pub script_mtime: u64,
    pub started_at: Option<f64>,
    pub ended_at: Option<f64>,
    pub format_info: String,
    pub fps: f64,
    pub error: String,
}

#[derive(Default)]
pub struct RenderManager {
    pub jobs: Mutex<Vec<RenderJobState>>,
    pub stop_flags: Mutex<HashMap<String, Arc<AtomicBool>>>,
    pub pause_flags: Mutex<HashMap<String, Arc<AtomicBool>>>,
    pub active_pids: Mutex<HashMap<String, Vec<u32>>>,
}

const MOVIE_EXTS: &[&str] = &["mov", "mp4", "m4v", "mxf", "avi", "mkv", "webm", "gif"];

pub fn is_movie_output_path(path: &str) -> bool {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    MOVIE_EXTS.contains(&ext.as_str())
}

impl RenderJobState {
    pub fn is_movie(&self) -> bool {
        self.outputs.iter().any(|(_, p)| is_movie_output_path(p))
    }
}

impl RenderManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn init_frames_and_chunks(job: &mut RenderJobState) {
        let frames = parse_frames(&job.range_text);
        let pat = job.outputs.first().map(|(_, p)| p.as_str()).unwrap_or("");
        let is_movie = job.is_movie();
        job.chunks = if is_movie && !frames.is_empty() {
            let first = frames[0];
            let last = *frames.last().unwrap_or(&first);
            let rtext = if first == last { format!("{first}") } else { format!("{first}-{last}") };
            vec![ChunkInfo {
                id: 1,
                label: "C01".into(),
                frames: frames.clone(),
                range_text: rtext,
                state: "queued".into(),
                worker: String::new(),
                done_count: 0,
                attempts: 0,
                elapsed_secs: 0.0,
                note: "movie (single RANGE)".into(),
            }]
        } else {
            Self::build_chunks(&frames, job.chunk_size)
        };
        let mut frame_to_chunk = HashMap::new();
        for c in &job.chunks {
            for &fr in &c.frames {
                frame_to_chunk.insert(fr, c.label.clone());
            }
        }
        let mut map = BTreeMap::new();
        let mut done_cnt = 0usize;
        for f in &frames {
            let out_p = expand_frame_path(pat, *f, "main");
            let (exists, sz) = if is_movie {
                (false, 0)
            } else {
                let meta = fs::metadata(Path::new(&out_p)).ok();
                let ex = meta.as_ref().map(|m| m.is_file() && m.len() > 0).unwrap_or(false);
                (ex, meta.map(|m| m.len()).unwrap_or(0))
            };
            if exists {
                done_cnt += 1;
            }
            map.insert(
                *f,
                FrameRecord {
                    frame: *f,
                    state: if exists { "skipped".into() } else { "queued".into() },
                    chunk: frame_to_chunk.get(f).cloned().unwrap_or_default(),
                    worker: String::new(),
                    secs: None,
                    size_bytes: sz,
                    check_frames: if exists { "ok".into() } else { "not on disk".into() },
                    check_pixels: "not checked".into(),
                    output_path: out_p,
                },
            );
        }
        job.frames = map;
        job.frames_total = frames.len();
        job.frames_done = done_cnt;
    }

    /// Refresh a job from its original `.nk` on disk if modified; logs `(modified YYYY-MM-DD HH:MM:SS)`.
    pub fn refresh_from_nk(job: &mut RenderJobState) -> bool {
        let orig_owned = job.script.clone();
        let orig = Path::new(&orig_owned);
        if orig_owned.is_empty() || !orig.is_file() {
            return false;
        }
        let Ok(orig_bytes) = fs::read(orig) else {
            return false;
        };
        let snap_owned = job.snapshot.clone();
        let snap = Path::new(&snap_owned);
        if !snap_owned.is_empty() && snap.is_file() {
            if let Ok(sb) = fs::read(snap) {
                if sb == orig_bytes {
                    return false;
                }
            }
        }
        if !job.snapshot.is_empty() {
            if let Some(p) = snap.parent() {
                let _ = fs::create_dir_all(p);
            }
            let _ = fs::copy(orig, snap);
        }
        if let Ok(parsed) = parse_nk_file(orig, false) {
            let map: HashMap<String, String> = parsed
                .writes
                .iter()
                .map(|w| (w.name.clone(), w.output.clone()))
                .collect();
            for (wn, out) in &mut job.outputs {
                if let Some(new_out) = map.get(wn) {
                    if !new_out.is_empty() {
                        *out = new_out.clone();
                    }
                }
            }
            job.first = parsed.first_frame;
            job.last = parsed.last_frame;
            job.fps = parsed.fps;
            job.format_info = parsed.format;
            job.range_text = format!("{}-{}", parsed.first_frame, parsed.last_frame);
            Self::init_frames_and_chunks(job);
        }
        let mtime = fs::metadata(orig)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        job.script_mtime = mtime;
        let ts_str = fs::metadata(orig)
            .and_then(|m| m.modified())
            .map(|t| {
                let dt: DateTime<Local> = t.into();
                dt.format("%Y-%m-%d %H:%M:%S").to_string()
            })
            .unwrap_or_default();
        let bname = orig.file_name().and_then(|n| n.to_str()).unwrap_or("script.nk");
        job.logs.push(if ts_str.is_empty() {
            format!("Refreshed latest .nk script: {bname}")
        } else {
            format!("Refreshed latest .nk script: {bname} (modified {ts_str})")
        });
        true
    }

    /// Build dynamic chunks (shrinking toward the tail so all workers finish together).
    pub fn build_chunks(frames: &[i64], base_chunk: usize) -> Vec<ChunkInfo> {
        let mut out = Vec::new();
        let mut idx = 0usize;
        let mut cid = 1u32;
        let step = base_chunk.max(1);
        while idx < frames.len() {
            let rem = frames.len() - idx;
            let take = if rem <= step { rem } else { step.min((rem / 2).max(1)) };
            let slice = &frames[idx..idx + take];
            let rtext = if slice.len() == 1 {
                slice[0].to_string()
            } else {
                format!("{}-{}", slice[0], slice[slice.len() - 1])
            };
            out.push(ChunkInfo {
                id: cid,
                label: format!("C{cid:02}"),
                frames: slice.to_vec(),
                range_text: rtext,
                state: "queued".into(),
                worker: String::new(),
                done_count: 0,
                attempts: 0,
                elapsed_secs: 0.0,
                note: String::new(),
            });
            idx += take;
            cid += 1;
        }
        out
    }

    /// Scan output frames on disk and update FrameRecord status + size + check_frames.
    pub fn scan_disk_frames(job: &mut RenderJobState, keep_done_for_rerender: bool) -> usize {
        if job.is_movie() {
            let pat = job.outputs.first().map(|(_, p)| p.as_str()).unwrap_or("");
            for (fr, rec) in job.frames.iter_mut() {
                rec.output_path = expand_frame_path(pat, *fr, "main");
                if keep_done_for_rerender {
                    rec.state = "queued".into();
                    rec.check_frames = "queued".into();
                }
            }
            return job.frames.values().filter(|r| r.state == "done").count();
        }
        let pat = job.outputs.first().map(|(_, p)| p.as_str()).unwrap_or("");
        let mut done_cnt = 0usize;
        for (fr, rec) in job.frames.iter_mut() {
            let out_p = expand_frame_path(pat, *fr, "main");
            rec.output_path = out_p.clone();
            if keep_done_for_rerender {
                rec.state = "queued".into();
                rec.check_frames = "queued".into();
                continue;
            }
            if frame_exists_nonempty(pat, *fr) {
                let sz = fs::metadata(Path::new(&out_p)).map(|m| m.len()).unwrap_or(0);
                rec.size_bytes = sz;
                if rec.state == "queued" || rec.state == "failed" {
                    rec.state = "skipped".into();
                }
                rec.check_frames = "ok".into();
                done_cnt += 1;
            } else {
                rec.size_bytes = 0;
                rec.state = "queued".into();
                rec.check_frames = "missing".into();
            }
        }
        job.frames_done = done_cnt;
        done_cnt
    }

    /// Run pixel QC on all existing rendered frames of `job` in parallel using `rayon`.
    pub fn check_job_pixels(job: &mut RenderJobState) -> (usize, usize) {
        let targets: Vec<(i64, String)> = job
            .frames
            .iter()
            .filter_map(|(&f, rec)| {
                let p = Path::new(&rec.output_path);
                let is_exr = p
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.eq_ignore_ascii_case("exr"))
                    .unwrap_or(false);
                if is_exr && p.is_file() {
                    Some((f, rec.output_path.clone()))
                } else {
                    None
                }
            })
            .collect();

        let results: Vec<(i64, Result<Vec<String>, String>)> = targets
            .par_iter()
            .map(|(f, path_str)| {
                let res = decode_exr_planar(Path::new(path_str), 512).map(|buf| {
                    let qc = run_pixel_qc(&buf);
                    if qc.ok {
                        Vec::new()
                    } else {
                        qc.flags
                    }
                });
                (*f, res)
            })
            .collect();

        let mut checked = 0usize;
        let mut bad = 0usize;
        for (f, res) in results {
            checked += 1;
            if let Some(rec) = job.frames.get_mut(&f) {
                match res {
                    Ok(flags) if flags.is_empty() => {
                        rec.check_pixels = "ok".into();
                    }
                    Ok(flags) => {
                        bad += 1;
                        rec.check_pixels = flags.join(", ");
                        rec.state = "small".into();
                    }
                    Err(e) => {
                        bad += 1;
                        rec.check_pixels = format!("err: {e}");
                        rec.state = "failed".into();
                    }
                }
            }
        }
        (checked, bad)
    }

    /// Persist clean session queue atomically to `settings/queue.json`.
    pub fn save_queue(&self) {
        if let Ok(jobs) = self.jobs.lock() {
            if let Ok(txt) = serde_json::to_string_pretty(&*jobs) {
                let _ = atomic_write_string(&queue_file(), &txt);
            }
        }
    }

    /// Return all currently active Nuke worker PIDs owned by RENDER+.
    pub fn all_worker_pids(&self) -> Vec<u32> {
        self.active_pids
            .lock()
            .map(|m| m.values().flatten().copied().collect())
            .unwrap_or_default()
    }

    /// Update live CPU/RAM/GPU metrics on matching worker records.
    pub fn update_worker_metrics(&self, stats: &[(u32, f32, f64)], gpu_pct: f32, vram_gb: f64) {
        if stats.is_empty() {
            return;
        }
        if let Ok(mut jobs) = self.jobs.lock() {
            for j in jobs.iter_mut() {
                if !j.state.is_active() {
                    continue;
                }
                for w in &mut j.workers {
                    if w.state == "gone" {
                        continue;
                    }
                    if let Some(&(_, cpu, ram)) = stats.iter().find(|&&(pid, _, _)| pid == w.pid) {
                        w.cpu_pct = cpu;
                        w.ram_gb = ram;
                        w.gpu_pct = gpu_pct;
                        w.vram_gb = vram_gb;
                    }
                }
            }
        }
    }

    /// Restore clean session queue from `settings/queue.json`.
    pub fn load_queue(&self) {
        if let Ok(raw) = fs::read_to_string(queue_file()) {
            if let Ok(mut list) = serde_json::from_str::<Vec<RenderJobState>>(&raw) {
                for j in &mut list {
                    if j.state.is_active() {
                        j.state = RenderState::Stopped;
                    }
                }
                if let Ok(mut guard) = self.jobs.lock() {
                    *guard = list;
                }
            }
        }
    }

    /// Pick next `waiting` job (or `ready` job if `include_ready`) whose `depends_on` is satisfied.
    pub fn next_queued_job_id(jobs: &[RenderJobState], include_ready: bool) -> Option<String> {
        let dep_ok = |j: &RenderJobState| match &j.depends_on {
            None => true,
            Some(dep) => jobs.iter().any(|d| &d.id == dep && d.state == RenderState::Done),
        };
        if let Some(w) = jobs.iter().filter(|j| j.state == RenderState::Waiting).find(|j| dep_ok(j)) {
            return Some(w.id.clone());
        }
        if include_ready {
            return jobs
                .iter()
                .filter(|j| j.state == RenderState::Ready)
                .find(|j| dep_ok(j))
                .map(|j| j.id.clone());
        }
        None
    }

    /// Pick next `ready` job whose `depends_on` is satisfied (`auto_next`).
    pub fn next_ready_job_id(jobs: &[RenderJobState]) -> Option<String> {
        Self::next_queued_job_id(jobs, true)
    }
}

/// Spawn silent Nuke worker processes (`CREATE_NO_WINDOW`) for a job's queued chunks and stream `TRD`/`JKR` IPC.
pub fn run_job_workers(
    job_id: String,
    settings: Settings,
    mgr: Arc<RenderManager>,
    stop_flag: Arc<AtomicBool>,
    pause_flag: Arc<AtomicBool>,
    on_update: Arc<dyn Fn() + Send + Sync>,
    on_log: Arc<dyn Fn(String) + Send + Sync>,
) {
    let job_snap = {
        let Ok(list) = mgr.jobs.lock() else { return };
        let Some(j) = list.iter().find(|x| x.id == job_id).cloned() else { return };
        j
    };
    let worker_py = app_root().join("trender_worker.py");
    if !worker_py.is_file() || job_snap.nuke_exe.is_empty() || !Path::new(&job_snap.nuke_exe).is_file() {
        if let Ok(mut list) = mgr.jobs.lock() {
            if let Some(j) = list.iter_mut().find(|x| x.id == job_id) {
                j.state = RenderState::Failed;
                j.error = "Nuke executable or trender_worker.py missing".into();
                j.logs.push(j.error.clone());
            }
        }
        on_update();
        return;
    }

    let queued_chunks: Vec<ChunkInfo> = job_snap
        .chunks
        .iter()
        .filter(|c| c.state == "queued")
        .cloned()
        .collect();
    if queued_chunks.is_empty() {
        if let Ok(mut list) = mgr.jobs.lock() {
            if let Some(j) = list.iter_mut().find(|x| x.id == job_id) {
                j.state = RenderState::Done;
                j.ended_at = Some(now_secs());
            }
        }
        on_update();
        return;
    }

    let is_movie = job_snap.is_movie();
    let chunk_queue = Arc::new(Mutex::new(std::collections::VecDeque::from(queued_chunks)));
    let num_workers = if is_movie {
        1
    } else {
        (job_snap.workers_target.max(1) as usize).min(chunk_queue.lock().unwrap().len().max(1))
    };
    let mut handles = Vec::new();
    let major = nuke_major_version(&job_snap.nuke_exe).unwrap_or(13);
    let staged_ramp = settings.extra.get("staged_gpu_ramp").and_then(|v| v.as_bool()).unwrap_or(true);
    let after_sent = Arc::new(AtomicBool::new(false));
    let fail_abort = Arc::new(AtomicBool::new(false));
    let consecutive_fails = Arc::new(AtomicU32::new(0));
    let fail_limit = settings.consecutive_fail_limit.max(1);

    for wi in 1..=num_workers {
        let wid = format!("W{wi:02}");
        let jid = job_id.clone();
        let jsnap = job_snap.clone();
        let set_c = settings.clone();
        let wpy = worker_py.clone();
        let q_c = Arc::clone(&chunk_queue);
        let mgr_c = Arc::clone(&mgr);
        let stop_c = Arc::clone(&stop_flag);
        let pause_c = Arc::clone(&pause_flag);
        let upd_c = Arc::clone(&on_update);
        let log_c = Arc::clone(&on_log);
        let after_c = Arc::clone(&after_sent);
        let fabort_c = Arc::clone(&fail_abort);
        let cfails_c = Arc::clone(&consecutive_fails);

        handles.push(std::thread::spawn(move || {
            if staged_ramp && wi > 1 {
                std::thread::sleep(std::time::Duration::from_millis(((wi - 1) as u64) * 350));
            }
            if stop_c.load(Ordering::Relaxed) {
                return;
            }
            let script = if !jsnap.snapshot.is_empty() && Path::new(&jsnap.snapshot).is_file() {
                jsnap.snapshot.clone()
            } else {
                jsnap.script.clone()
            };
            let write_names: Vec<&str> = jsnap.outputs.iter().map(|(n, _)| n.as_str()).collect();
            let mut cmd = silent(&jsnap.nuke_exe);
            if let Some(nuke_dir) = Path::new(&jsnap.nuke_exe).parent() {
                if nuke_dir.is_dir() {
                    cmd.current_dir(nuke_dir);
                }
            }
            if let Some(home) = dirs::home_dir() {
                let lic_cands = [
                    home.join(".nuke").join("nuke").join("script").join("DLL").join("OpticalFlaresLicense.lic"),
                    home.join(".nuke").join("OpticalFlaresLicense.lic"),
                ];
                if let Some(lic_dir) = lic_cands.iter().find(|p| p.is_file()).and_then(|p| p.parent()) {
                    let ld = lic_dir.to_string_lossy().to_string();
                    cmd.env("OPTICAL_FLARES_LICENSE_PATH", &ld);
                    cmd.env("VIDEOCOPILOT_LICENSE_PATH", &ld);
                }
            }
            cmd.arg("-i");
            if jsnap.use_nukex {
                cmd.arg("--nukex");
            }
            if jsnap.use_gpu {
                let gpu_idx = set_c.extra.get("gpu_index").and_then(|v| v.as_u64()).unwrap_or(0);
                cmd.args(["--gpu", &gpu_idx.to_string()]);
                cmd.env("TRENDER_FORCE_NODE_GPU", "1");
                cmd.env("TRENDER_GPU_INDEX", gpu_idx.to_string());
            }
            let cpu_total = std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(8);
            let eff_threads = if is_movie {
                (jsnap.threads.max(1) * jsnap.workers_target.max(1)).min(cpu_total).max(jsnap.threads.max(1))
            } else {
                jsnap.threads.max(1)
            };
            let eff_ram = if is_movie {
                (jsnap.ram_gb.max(1) * jsnap.workers_target.max(1)).min(128)
            } else {
                jsnap.ram_gb.max(1)
            };
            if set_c.extra.get("limit_plugin_threads").and_then(|v| v.as_bool()).unwrap_or(true) {
                let t_str = eff_threads.to_string();
                cmd.env("OMP_NUM_THREADS", &t_str);
                cmd.env("MKL_NUM_THREADS", &t_str);
                cmd.env("TBB_NUM_THREADS", &t_str);
                cmd.env("OPENBLAS_NUM_THREADS", &t_str);
            }
            if jsnap.proxy_mode {
                cmd.arg("-p");
            }
            if jsnap.use_local_file_cache && major >= 14 {
                cmd.arg("--use-local-file-cache");
            }
            let os_cache_root = match std::env::consts::OS {
                "macos" => &set_c.local_cache_mac,
                "linux" => &set_c.local_cache_linux,
                _ => &set_c.local_cache_win,
            };
            let opts_json = serde_json::json!({
                "proxy_mode": jsnap.proxy_mode,
                "use_local_file_cache": jsnap.use_local_file_cache,
                "auto_update_localization": jsnap.auto_update_localization,
                "local_cache_root": os_cache_root,
                "network_mount_prefixes": set_c.network_mount_prefixes,
                "path_mappings": set_c.extra.get("path_mappings").and_then(|v| v.as_str()).unwrap_or(""),
            })
            .to_string();
            cmd.env("TRENDER_OPTS", opts_json);
            cmd.args(["-m", &eff_threads.to_string(), "-c", &format!("{}G", eff_ram), "-t"])
                .arg(&wpy)
                .arg(&script)
                .arg(&jsnap.script)
                .arg(write_names.join("|"))
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());

            let Ok(mut child) = cmd.spawn() else {
                return;
            };
            let pid = child.id();
            if let Ok(mut pm) = mgr_c.active_pids.lock() {
                pm.entry(jid.clone()).or_default().push(pid);
            }
            if let Ok(mut list) = mgr_c.jobs.lock() {
                if let Some(j) = list.iter_mut().find(|x| x.id == jid) {
                    j.workers.push(WorkerRecord {
                        wid: wid.clone(),
                        pid,
                        script_name: j.name.clone(),
                        state: "loading".into(),
                        chunk: String::new(),
                        frame: None,
                        cpu_pct: 0.0,
                        ram_gb: 0.0,
                        cache_str: String::new(),
                        gpu_pct: 0.0,
                        vram_gb: 0.0,
                        frames_done: 0,
                        avg_frame_secs: None,
                        last_frame_secs: None,
                        load_secs: None,
                        started_at: now_secs(),
                        segments: vec![WorkerSegment {
                            kind: "load".into(),
                            label: "loading".into(),
                            start: now_secs(),
                            end: None,
                            state: "loading".into(),
                        }],
                    });
                }
            }
            upd_c();

            let mut stdin = child.stdin.take();
            if let Some(stderr) = child.stderr.take() {
                let wid_err = wid.clone();
                let jid_err = jid.clone();
                let mgr_err = Arc::clone(&mgr_c);
                let log_err = Arc::clone(&log_c);
                std::thread::spawn(move || {
                    for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                        if line.trim().is_empty() {
                            continue;
                        }
                        let msg = format!("[{wid_err}] {line}");
                        log_err(msg.clone());
                        if let Ok(mut list) = mgr_err.jobs.lock() {
                            if let Some(j) = list.iter_mut().find(|x| x.id == jid_err) {
                                j.logs.push(msg);
                                if j.logs.len() > 1500 {
                                    j.logs.drain(0..300);
                                }
                            }
                        }
                    }
                });
            }
            if let Some(stdout) = child.stdout.take() {
                let reader = BufReader::new(stdout);
                for line in reader.lines().map_while(Result::ok) {
                    if stop_c.load(Ordering::Relaxed) || fabort_c.load(Ordering::Relaxed) {
                        if let Some(ref mut sin) = stdin {
                            let _ = writeln!(sin, "QUIT");
                        }
                        let _ = child.kill();
                        break;
                    }
                    while pause_c.load(Ordering::Relaxed) && !stop_c.load(Ordering::Relaxed) {
                        std::thread::sleep(std::time::Duration::from_millis(120));
                    }
                    if let Some(clean) = clean_worker_log_line(&line) {
                        let msg = format!("[{wid}] {clean}");
                        log_c(msg.clone());
                        if let Ok(mut list) = mgr_c.jobs.lock() {
                            if let Some(j) = list.iter_mut().find(|x| x.id == jid) {
                                j.logs.push(msg);
                                if j.logs.len() > 1500 {
                                    j.logs.drain(0..300);
                                }
                            }
                        }
                    }
                    let Some(cmd_line) = extract_protocol_cmd(&line) else {
                        continue;
                    };
                    if cmd_line.starts_with("READY") {
                        let next_chunk = q_c.lock().ok().and_then(|mut q| q.pop_front());
                        if let Some(ch) = next_chunk {
                            let spec = ch.frames.iter().map(|f| f.to_string()).collect::<Vec<_>>().join(",");
                            if let Some(ref mut sin) = stdin {
                                if is_movie && !ch.frames.is_empty() {
                                    let first = ch.frames[0];
                                    let last = *ch.frames.last().unwrap_or(&first);
                                    let _ = writeln!(sin, "RANGE {} {first} {last}", ch.label);
                                } else {
                                    let _ = writeln!(sin, "RENDER {} {spec}", ch.label);
                                }
                            }
                            if let Ok(mut list) = mgr_c.jobs.lock() {
                                if let Some(j) = list.iter_mut().find(|x| x.id == jid) {
                                    if let Some(w) = j.workers.iter_mut().find(|x| x.wid == wid) {
                                        w.state = "busy".into();
                                        w.chunk = ch.label.clone();
                                        if let Some(last_seg) = w.segments.last_mut() {
                                            last_seg.end = Some(now_secs());
                                            last_seg.state = "done".into();
                                        }
                                        w.segments.push(WorkerSegment {
                                            kind: "chunk".into(),
                                            label: ch.label.clone(),
                                            start: now_secs(),
                                            end: None,
                                            state: "rendering".into(),
                                        });
                                    }
                                    if let Some(c) = j.chunks.iter_mut().find(|x| x.id == ch.id) {
                                        c.state = "rendering".into();
                                        c.worker = wid.clone();
                                    }
                                }
                            }
                            upd_c();
                        } else if let Some(ref mut sin) = stdin {
                            let _ = writeln!(sin, "QUIT");
                        }
                    } else if let Some(rest) = cmd_line.strip_prefix("START ") {
                        if let Ok(fnum) = rest.trim().parse::<i64>() {
                            if let Ok(mut list) = mgr_c.jobs.lock() {
                                if let Some(j) = list.iter_mut().find(|x| x.id == jid) {
                                    if let Some(fr) = j.frames.get_mut(&fnum) {
                                        fr.state = "rendering".into();
                                        fr.worker = wid.clone();
                                    }
                                    if let Some(w) = j.workers.iter_mut().find(|x| x.wid == wid) {
                                        w.frame = Some(fnum);
                                    }
                                }
                            }
                            upd_c();
                        }
                    } else if let Some(rest) = cmd_line.strip_prefix("FRAME ") {
                        cfails_c.store(0, Ordering::Relaxed);
                        let parts: Vec<&str> = rest.split_whitespace().collect();
                        if let Some(fnum) = parts.first().and_then(|s| s.parse::<i64>().ok()) {
                            let fsecs = parts.get(1).and_then(|s| s.parse::<f64>().ok());
                            if let Ok(mut list) = mgr_c.jobs.lock() {
                                if let Some(j) = list.iter_mut().find(|x| x.id == jid) {
                                    let mut ch_label = String::new();
                                    if let Some(fr) = j.frames.get_mut(&fnum) {
                                        fr.state = "done".into();
                                        fr.worker = wid.clone();
                                        fr.secs = fsecs;
                                        fr.check_frames = "ok".into();
                                        fr.size_bytes = fs::metadata(Path::new(&fr.output_path))
                                            .map(|m| m.len())
                                            .unwrap_or(0);
                                        ch_label = fr.chunk.clone();
                                    }
                                    if let Some(c) = j.chunks.iter_mut().find(|x| x.label == ch_label) {
                                        c.done_count += 1;
                                        if let Some(s) = fsecs {
                                            c.elapsed_secs += s;
                                        }
                                    }
                                    j.frames_done = j.frames.values().filter(|r| r.state == "done" || r.state == "skipped").count();
                                    if let Some(w) = j.workers.iter_mut().find(|x| x.wid == wid) {
                                        w.frames_done += 1;
                                        w.frame = Some(fnum);
                                        w.last_frame_secs = fsecs;
                                        if let Some(s) = fsecs {
                                            let n = w.frames_done as f64;
                                            w.avg_frame_secs = Some(match w.avg_frame_secs {
                                                Some(prev) => ((prev * (n - 1.0)) + s) / n,
                                                None => s,
                                            });
                                        }
                                    }
                                }
                            }
                            upd_c();
                        }
                    } else if let Some(rest) = cmd_line.strip_prefix("FAIL ") {
                        let parts: Vec<&str> = rest.splitn(3, ' ').collect();
                        let reason = parts.get(2).copied().unwrap_or("Frame failed");
                        let c_cnt = cfails_c.fetch_add(1, Ordering::Relaxed) + 1;
                        if let Some(fnum) = parts.get(1).and_then(|s| s.parse::<i64>().ok()) {
                            if let Ok(mut list) = mgr_c.jobs.lock() {
                                if let Some(j) = list.iter_mut().find(|x| x.id == jid) {
                                    if let Some(fr) = j.frames.get_mut(&fnum) {
                                        fr.state = "failed".into();
                                    }
                                    j.error = reason.to_string();
                                }
                            }
                        }
                        if set_c.skip_on_fail && c_cnt >= fail_limit && !fabort_c.swap(true, Ordering::SeqCst) {
                            let abort_msg = format!(
                                "Circuit breaker: {c_cnt} consecutive frame failures ({reason}) — skipping shot"
                            );
                            log_c(abort_msg.clone());
                            if let Ok(mut list) = mgr_c.jobs.lock() {
                                if let Some(j) = list.iter_mut().find(|x| x.id == jid) {
                                    j.error = abort_msg.clone();
                                    j.logs.push(abort_msg);
                                }
                            }
                            if let Some(ref mut sin) = stdin {
                                let _ = writeln!(sin, "QUIT");
                            }
                            let _ = child.kill();
                            upd_c();
                            break;
                        }
                        upd_c();
                    } else if let Some(rest) = cmd_line.strip_prefix("CHUNK ") {
                        let done_lbl = rest.trim().to_string();
                        if let Ok(mut list) = mgr_c.jobs.lock() {
                            if let Some(j) = list.iter_mut().find(|x| x.id == jid) {
                                if let Some(c) = j.chunks.iter_mut().find(|x| x.label == done_lbl) {
                                    c.state = "done".into();
                                }
                            }
                        }
                        if set_c.extra.get("soft_gpu_clear").and_then(|v| v.as_bool()).unwrap_or(true) {
                            if let Some(ref mut sin) = stdin {
                                let _ = writeln!(sin, "CLEAR_GPU");
                            }
                        }
                        let next_chunk = q_c.lock().ok().and_then(|mut q| q.pop_front());
                        if let Some(ch) = next_chunk {
                            let spec = ch.frames.iter().map(|f| f.to_string()).collect::<Vec<_>>().join(",");
                            if let Some(ref mut sin) = stdin {
                                if is_movie && !ch.frames.is_empty() {
                                    let first = ch.frames[0];
                                    let last = *ch.frames.last().unwrap_or(&first);
                                    let _ = writeln!(sin, "RANGE {} {first} {last}", ch.label);
                                } else {
                                    let _ = writeln!(sin, "RENDER {} {spec}", ch.label);
                                }
                            }
                            if let Ok(mut list) = mgr_c.jobs.lock() {
                                if let Some(j) = list.iter_mut().find(|x| x.id == jid) {
                                    if let Some(c) = j.chunks.iter_mut().find(|x| x.id == ch.id) {
                                        c.state = "rendering".into();
                                        c.worker = wid.clone();
                                    }
                                    if let Some(w) = j.workers.iter_mut().find(|x| x.wid == wid) {
                                        w.chunk = ch.label.clone();
                                        if let Some(last_seg) = w.segments.last_mut() {
                                            last_seg.end = Some(now_secs());
                                            last_seg.state = "done".into();
                                        }
                                        w.segments.push(WorkerSegment {
                                            kind: "chunk".into(),
                                            label: ch.label.clone(),
                                            start: now_secs(),
                                            end: None,
                                            state: "rendering".into(),
                                        });
                                    }
                                }
                            }
                        } else if let Some(ref mut sin) = stdin {
                            if !after_c.swap(true, Ordering::SeqCst) {
                                let _ = writeln!(sin, "AFTER");
                            }
                            let _ = writeln!(sin, "QUIT");
                        }
                        upd_c();
                    }
                }
            }
            let _ = child.wait();
            if let Ok(mut list) = mgr_c.jobs.lock() {
                if let Some(j) = list.iter_mut().find(|x| x.id == jid) {
                    if let Some(w) = j.workers.iter_mut().find(|x| x.wid == wid) {
                        w.state = "gone".into();
                        if let Some(last_seg) = w.segments.last_mut() {
                            if last_seg.end.is_none() {
                                last_seg.end = Some(now_secs());
                                last_seg.state = "done".into();
                            }
                        }
                    }
                }
            }
            upd_c();
        }));
    }

    for h in handles {
        let _ = h.join();
    }
    if let Ok(mut pm) = mgr.active_pids.lock() {
        pm.remove(&job_id);
    }
    let stopped = stop_flag.load(Ordering::Relaxed);
    let aborted_fail = fail_abort.load(Ordering::Relaxed);
    if let Ok(mut list) = mgr.jobs.lock() {
        if let Some(j) = list.iter_mut().find(|x| x.id == job_id) {
            let has_failed_frames = j.frames.values().any(|f| f.state == "failed");
            j.state = if aborted_fail || (has_failed_frames && j.frames_done == 0 && !stopped) {
                RenderState::Failed
            } else if stopped {
                RenderState::Stopped
            } else {
                RenderState::Done
            };
            j.ended_at = Some(now_secs());
            for c in &mut j.chunks {
                if c.state == "rendering" {
                    c.state = if aborted_fail {
                        "failed".into()
                    } else if stopped {
                        "stopped".into()
                    } else {
                        "done".into()
                    };
                }
            }
        }
    }
    mgr.save_queue();
    on_update();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_job(id: &str, st: RenderState, dep: Option<&str>) -> RenderJobState {
        RenderJobState {
            id: id.into(),
            number: 1,
            name: id.into(),
            script: String::new(),
            snapshot: String::new(),
            nuke_exe: String::new(),
            range_text: "1-5".into(),
            first: 1,
            last: 5,
            slate: false,
            use_nukex: false,
            use_gpu: true,
            proxy_mode: false,
            use_local_file_cache: true,
            auto_update_localization: false,
            workers_target: 2,
            threads: 4,
            ram_gb: 16,
            chunk_size: 4,
            state: st,
            picked: false,
            depends_on: dep.map(str::to_string),
            outputs: Vec::new(),
            frames_done: 0,
            frames_total: 5,
            frames: BTreeMap::new(),
            chunks: Vec::new(),
            workers: Vec::new(),
            logs: Vec::new(),
            script_mtime: 0,
            started_at: None,
            ended_at: None,
            format_info: String::new(),
            fps: 24.0,
            error: String::new(),
        }
    }

    #[test]
    fn refresh_from_nk_logs_modified_timestamp() {
        let dir = std::env::temp_dir().join(format!("rp_sched_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let src = dir.join("shot_v01.nk");
        let snap = dir.join("snap.nk");
        fs::write(&src, "Root {\n first_frame 1\n last_frame 5\n}\nWrite {\n name W1\n file \"E:/old.####.exr\"\n}\n").unwrap();
        fs::copy(&src, &snap).unwrap();
        fs::write(&src, "Root {\n first_frame 1\n last_frame 10\n}\nWrite {\n name W1\n file \"E:/new.####.exr\"\n}\n").unwrap();

        let mut job = mk_job("j1", RenderState::Done, None);
        job.script = src.to_string_lossy().into();
        job.snapshot = snap.to_string_lossy().into();
        job.outputs = vec![("W1".into(), "E:/old.####.exr".into())];
        assert!(RenderManager::refresh_from_nk(&mut job));
        assert_eq!(job.last, 10);
        assert_eq!(job.outputs[0].1, "E:/new.####.exr");
        assert!(job.logs.iter().any(|l| l.contains("(modified ")));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn auto_next_respects_dependencies() {
        let list = vec![
            mk_job("j1", RenderState::Rendering, None),
            mk_job("j2", RenderState::Ready, Some("j1")),
            mk_job("j3", RenderState::Ready, None),
        ];
        assert_eq!(RenderManager::next_ready_job_id(&list).as_deref(), Some("j3"));
    }

    #[test]
    fn movie_output_uses_single_chunk() {
        let mut job = mk_job("jm", RenderState::Ready, None);
        job.range_text = "1-25".into();
        job.chunk_size = 5;
        job.outputs = vec![("Write1".into(), "E:/out/shot.mov".into())];
        assert!(job.is_movie());
        RenderManager::init_frames_and_chunks(&mut job);
        assert_eq!(job.chunks.len(), 1);
        assert_eq!(job.chunks[0].frames.len(), 25);
        assert_eq!(job.chunks[0].range_text, "1-25");
    }

    #[test]
    fn parses_prefixed_trd_and_filters_noisy_logs() {
        assert_eq!(extract_protocol_cmd(".9TRD FRAME 18 0.812"), Some("FRAME 18 0.812"));
        assert_eq!(clean_worker_log_line(".5"), None);
        assert_eq!(clean_worker_log_line("Total render time: 0.79 seconds"), None);
        assert_eq!(clean_worker_log_line(".9TRD FRAME 18 0.812"), None);
        assert_eq!(clean_worker_log_line("TRD START 19"), None);
        assert_eq!(
            clean_worker_log_line("Writing E:/out/shot.0018.exr took 0.79 seconds").as_deref(),
            Some("Writing E:/out/shot.0018.exr took 0.79 seconds")
        );
    }
}
