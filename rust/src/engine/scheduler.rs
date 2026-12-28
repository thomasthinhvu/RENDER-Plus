//! Render Queue Manager, `.nk` Auto-Refresh, Dynamic Chunking, Multi-Worker Pool & Silent Worker IPC.
use crate::core::models::{RenderState, Settings};
use crate::core::paths::{app_root, atomic_write_string, queue_file};
use crate::core::process::silent;
use crate::engine::exr_color_qc::{decode_exr_planar, run_pixel_qc};
use crate::engine::frame_spec::{expand_frame_path, frame_exists_nonempty, parse_frames};
use crate::engine::nk_parser::parse_nk_file;
use crate::hw::telemetry::GpuMetrics;
use crate::hw::turbo::{compute_smart_hw_plan_adaptive, is_cuda_oom_error};
use chrono::{DateTime, Local};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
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

/// Force-kill a worker PID and any child processes immediately (silent, no console flash).
pub fn kill_process_tree(pid: u32) {
    #[cfg(windows)]
    {
        let pid_s = pid.to_string();
        let _ = silent("taskkill")
            .args(["/F", "/T", "/PID", &pid_s])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(not(windows))]
    {
        let pid_s = pid.to_string();
        let _ = silent("pkill")
            .args(["-9", "-P", &pid_s])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let _ = silent("kill")
            .args(["-9", &pid_s])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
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
    #[serde(default)]
    pub bottleneck_tag: String,
}

#[derive(Default)]
pub struct RenderManager {
    pub jobs: Mutex<Vec<RenderJobState>>,
    pub stop_flags: Mutex<HashMap<String, Arc<AtomicBool>>>,
    pub pause_flags: Mutex<HashMap<String, Arc<AtomicBool>>>,
    pub active_pids: Mutex<HashMap<String, Vec<u32>>>,
    pub running_jobs: Mutex<HashSet<String>>,
    pub save_lock: Mutex<()>,
    pub serialize_single: AtomicBool,
}

/// RAII guard guaranteeing a job's execution slot in `running_jobs` is released even on panic.
pub struct JobRunGuard {
    mgr: Arc<RenderManager>,
    job_id: String,
}

impl Drop for JobRunGuard {
    fn drop(&mut self) {
        self.mgr.release_job_run(&self.job_id);
    }
}

impl RenderManager {
    pub fn try_acquire_job_run(&self, id: &str) -> bool {
        self.running_jobs
            .lock()
            .map(|mut set| set.insert(id.to_string()))
            .unwrap_or(false)
    }

    pub fn release_job_run(&self, id: &str) {
        if let Ok(mut set) = self.running_jobs.lock() {
            set.remove(id);
        }
    }

    pub fn acquire_job_run_guard(self: &Arc<Self>, id: &str) -> Option<JobRunGuard> {
        if self.try_acquire_job_run(id) {
            Some(JobRunGuard {
                mgr: Arc::clone(self),
                job_id: id.to_string(),
            })
        } else {
            None
        }
    }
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

    /// Immediately flag jobs as stopped, unpause them, and force-kill active Nuke worker process trees.
    pub fn stop_and_kill_jobs(&self, ids: &[String]) {
        if ids.is_empty() {
            return;
        }
        if let Ok(sf) = self.stop_flags.lock() {
            for id in ids {
                if let Some(flag) = sf.get(id) {
                    flag.store(true, Ordering::SeqCst);
                }
            }
        }
        if let Ok(pf) = self.pause_flags.lock() {
            for id in ids {
                if let Some(flag) = pf.get(id) {
                    flag.store(false, Ordering::SeqCst);
                }
            }
        }
        let mut pids = Vec::new();
        if let Ok(mut pm) = self.active_pids.lock() {
            for id in ids {
                if let Some(list) = pm.remove(id) {
                    pids.extend(list);
                }
            }
        }
        for pid in pids {
            if pid > 0 {
                kill_process_tree(pid);
            }
        }
    }

    /// Yield a running job cleanly back to `Waiting`, kill its workers to free GPU/VRAM, and serialize 1 shot at a time.
    pub fn yield_job_to_waiting(&self, id: &str, reason: &str) {
        self.serialize_single.store(true, Ordering::SeqCst);
        self.stop_and_kill_jobs(&[id.to_string()]);
        if let Ok(mut list) = self.jobs.lock() {
            if let Some(j) = list.iter_mut().find(|x| x.id == id) {
                j.state = RenderState::Waiting;
                j.workers.clear();
                j.frames_done = 0;
                let rem: Vec<i64> = j.frames.keys().copied().collect();
                for rec in j.frames.values_mut() {
                    rec.state = "queued".into();
                }
                j.chunks = Self::build_chunks_for_job(j, &rem, j.chunk_size);
                j.ended_at = None;
                j.logs.push(reason.to_string());
            }
        }
        self.save_queue();
    }

    pub fn init_frames_and_chunks(job: &mut RenderJobState) {
        let frames = parse_frames(&job.range_text);
        let pat = job.outputs.first().map(|(_, p)| p.as_str()).unwrap_or("");
        let is_movie = job.is_movie();
        job.chunks = Self::build_chunks_for_job(job, &frames, job.chunk_size);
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

    /// Movie-safe chunk builder: movie containers ALWAYS stay in 1 single `C01` RANGE chunk.
    pub fn build_chunks_for_job(job: &RenderJobState, frames: &[i64], base_chunk: usize) -> Vec<ChunkInfo> {
        if frames.is_empty() {
            return Vec::new();
        }
        if job.is_movie() {
            let first = frames[0];
            let last = *frames.last().unwrap_or(&first);
            let rtext = if first == last { format!("{first}") } else { format!("{first}-{last}") };
            return vec![ChunkInfo {
                id: 1,
                label: "C01".into(),
                frames: frames.to_vec(),
                range_text: rtext,
                state: "queued".into(),
                worker: String::new(),
                done_count: 0,
                attempts: 0,
                elapsed_secs: 0.0,
                note: "movie (single RANGE)".into(),
            }];
        }
        Self::build_chunks(frames, base_chunk)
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

    /// Persist clean session queue atomically to `settings/queue.json` without holding `jobs` lock during disk I/O.
    pub fn save_queue(&self) {
        let txt_opt = self
            .jobs
            .lock()
            .ok()
            .and_then(|jobs| serde_json::to_string_pretty(&*jobs).ok());
        if let Some(txt) = txt_opt {
            if let Ok(_guard) = self.save_lock.lock() {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VramGuardDecision {
    Hold,
    ParkOne,
    RetireOne,
    ResumeOne,
}

/// Pure hysteresis evaluator for the 1s closed-loop VRAM Guard.
pub fn evaluate_vram_guard(
    vram_pct: f32,
    soft_pct: f32,
    hard_pct: f32,
    hard_streak: u32,
    low_streak: u32,
    target_workers: u32,
    max_workers: u32,
) -> VramGuardDecision {
    let resume_pct = (soft_pct - 15.0).max(40.0);
    if vram_pct >= hard_pct && hard_streak >= 3 && target_workers > 1 {
        VramGuardDecision::RetireOne
    } else if vram_pct >= soft_pct && target_workers > 1 {
        VramGuardDecision::ParkOne
    } else if vram_pct < resume_pct && low_streak >= 10 && target_workers < max_workers {
        VramGuardDecision::ResumeOne
    } else {
        VramGuardDecision::Hold
    }
}

/// Spawn silent Nuke worker processes (`CREATE_NO_WINDOW`) for a job's queued chunks and stream `TRD`/`JKR` IPC.
#[allow(clippy::too_many_arguments)]
pub fn run_job_workers(
    job_id: String,
    settings: Settings,
    mgr: Arc<RenderManager>,
    gpu_shared: Arc<Mutex<GpuMetrics>>,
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
    let adaptive_on = settings
        .extra
        .get("adaptive_vram_guard")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let soft_vram_pct = settings
        .extra
        .get("vram_guard_pct")
        .and_then(|v| v.as_f64())
        .unwrap_or(85.0)
        .clamp(60.0, 95.0) as f32;
    let hard_vram_pct = (soft_vram_pct + 7.0).clamp(soft_vram_pct + 2.0, 96.0);

    let cpu_total = std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(8);
    let vram_total_gb = gpu_shared
        .lock()
        .ok()
        .map(|g| g.vram_total_mb / 1024.0)
        .unwrap_or(0.0);
    let rem_frames: Vec<i64> = job_snap
        .frames
        .iter()
        .filter(|(_, r)| r.state == "queued" || r.state == "failed")
        .map(|(&f, _)| f)
        .collect();

    let (eff_workers_target, eff_threads_base, eff_ram_base, base_flush_per_frame, ramp_ms, queued_chunks) =
        if adaptive_on && !is_movie {
            let script_path = if !job_snap.snapshot.is_empty() && Path::new(&job_snap.snapshot).is_file() {
                &job_snap.snapshot
            } else {
                &job_snap.script
            };
            let nk_text = fs::read_to_string(script_path).unwrap_or_default();
            let host_ram_gb = (job_snap.ram_gb.max(1) as f64) * (job_snap.workers_target.max(1) as f64) / 0.7;
            let plan = compute_smart_hw_plan_adaptive(
                &nk_text,
                cpu_total,
                host_ram_gb.max(32.0),
                vram_total_gb,
                job_snap.workers_target.max(1),
                job_snap.threads.max(1),
                job_snap.chunk_size.max(1) as u32,
                rem_frames.len(),
            );
            let msg = format!("[Auto-Tune] {}", plan.reason);
            on_log(msg.clone());
            let chunks = if (plan.chunk_size as usize) != job_snap.chunk_size && !rem_frames.is_empty() {
                let rebuilt = RenderManager::build_chunks(&rem_frames, plan.chunk_size as usize);
                if let Ok(mut list) = mgr.jobs.lock() {
                    if let Some(j) = list.iter_mut().find(|x| x.id == job_id) {
                        j.chunks = rebuilt.clone();
                        j.logs.push(msg);
                    }
                }
                rebuilt
            } else {
                if let Ok(mut list) = mgr.jobs.lock() {
                    if let Some(j) = list.iter_mut().find(|x| x.id == job_id) {
                        j.logs.push(msg);
                    }
                }
                queued_chunks
            };
            (
                plan.workers,
                plan.threads,
                plan.cache_gb.max(4),
                plan.flush_gpu_per_frame,
                plan.ramp_ms,
                chunks,
            )
        } else {
            (
                job_snap.workers_target.max(1),
                job_snap.threads.max(1),
                job_snap.ram_gb.max(1),
                false,
                350u64,
                queued_chunks,
            )
        };

    let chunk_queue = Arc::new(Mutex::new(std::collections::VecDeque::from(queued_chunks)));
    let num_workers = if is_movie {
        1
    } else {
        (eff_workers_target as usize).min(chunk_queue.lock().unwrap().len().max(1))
    };
    let mut handles = Vec::new();
    let staged_ramp = settings.extra.get("staged_gpu_ramp").and_then(|v| v.as_bool()).unwrap_or(true);
    let localised_warn_logged = Arc::new(AtomicBool::new(false));
    let after_sent = Arc::new(AtomicBool::new(false));
    let fail_abort = Arc::new(AtomicBool::new(false));
    let consecutive_fails = Arc::new(AtomicU32::new(0));
    let fail_limit = settings.consecutive_fail_limit.max(1);

    let vram_target_workers = Arc::new(AtomicU32::new(num_workers as u32));
    let retire_above_wid = Arc::new(AtomicU32::new(num_workers as u32));
    let flush_per_frame = Arc::new(AtomicBool::new(base_flush_per_frame));
    let cpu_fallback_needed = Arc::new(AtomicBool::new(false));
    let monitor_done = Arc::new(AtomicBool::new(false));

    // Lightweight 1s closed-loop VRAM Guard monitor thread.
    let monitor_handle = if adaptive_on && !is_movie && num_workers > 1 {
        let gpu_m = Arc::clone(&gpu_shared);
        let stop_m = Arc::clone(&stop_flag);
        let done_m = Arc::clone(&monitor_done);
        let tgt_m = Arc::clone(&vram_target_workers);
        let ret_m = Arc::clone(&retire_above_wid);
        let flush_m = Arc::clone(&flush_per_frame);
        let mgr_m = Arc::clone(&mgr);
        let jid_m = job_id.clone();
        let log_m = Arc::clone(&on_log);
        let max_w = num_workers as u32;
        Some(std::thread::spawn(move || {
            let mut hard_streak = 0u32;
            let mut low_streak = 0u32;
            while !done_m.load(Ordering::Relaxed) && !stop_m.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_secs(1));
                let vram_pct = gpu_m.lock().map(|g| g.vram_pct).unwrap_or(0.0);
                if vram_pct <= 0.1 {
                    continue;
                }
                if !base_flush_per_frame {
                    if vram_pct >= (soft_vram_pct - 5.0) {
                        flush_m.store(true, Ordering::Relaxed);
                    } else if vram_pct < (soft_vram_pct - 15.0) {
                        flush_m.store(false, Ordering::Relaxed);
                    }
                }
                if vram_pct >= hard_vram_pct {
                    hard_streak = hard_streak.saturating_add(1);
                    low_streak = 0;
                } else if vram_pct < (soft_vram_pct - 15.0).max(40.0) {
                    low_streak = low_streak.saturating_add(1);
                    hard_streak = 0;
                } else {
                    hard_streak = 0;
                    low_streak = 0;
                }
                let cur_tgt = tgt_m.load(Ordering::Relaxed);
                match evaluate_vram_guard(vram_pct, soft_vram_pct, hard_vram_pct, hard_streak, low_streak, cur_tgt, max_w) {
                    VramGuardDecision::RetireOne => {
                        let next = cur_tgt.saturating_sub(1).max(1);
                        tgt_m.store(next, Ordering::Relaxed);
                        ret_m.store(next, Ordering::Relaxed);
                        hard_streak = 0;
                        let msg = format!(
                            "[VRAM Guard] VRAM {:.0}% (3s) -> retiring W{:02} to stop PCIe thrashing (target {} worker(s))",
                            vram_pct, cur_tgt, next
                        );
                        log_m(msg.clone());
                        if let Ok(mut list) = mgr_m.jobs.lock() {
                            if let Some(j) = list.iter_mut().find(|x| x.id == jid_m) {
                                j.logs.push(msg);
                            }
                        }
                    }
                    VramGuardDecision::ParkOne => {
                        let next = cur_tgt.saturating_sub(1).max(1);
                        if next < cur_tgt {
                            tgt_m.store(next, Ordering::Relaxed);
                            let msg = format!(
                                "[VRAM Guard] VRAM {:.0}% >= {:.0}% -> parking W{:02} between chunks",
                                vram_pct, soft_vram_pct, cur_tgt
                            );
                            log_m(msg.clone());
                            if let Ok(mut list) = mgr_m.jobs.lock() {
                                if let Some(j) = list.iter_mut().find(|x| x.id == jid_m) {
                                    j.logs.push(msg);
                                }
                            }
                        }
                    }
                    VramGuardDecision::ResumeOne => {
                        let cur_ret = ret_m.load(Ordering::Relaxed);
                        if cur_tgt < cur_ret {
                            let next = (cur_tgt + 1).min(cur_ret);
                            tgt_m.store(next, Ordering::Relaxed);
                            low_streak = 0;
                            let msg = format!(
                                "[VRAM Guard] VRAM {:.0}% healthy -> resuming W{:02}",
                                vram_pct, next
                            );
                            log_m(msg.clone());
                            if let Ok(mut list) = mgr_m.jobs.lock() {
                                if let Some(j) = list.iter_mut().find(|x| x.id == jid_m) {
                                    j.logs.push(msg);
                                }
                            }
                        }
                    }
                    VramGuardDecision::Hold => {}
                }
            }
        }))
    } else {
        None
    };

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
        let tgt_c = Arc::clone(&vram_target_workers);
        let ret_c = Arc::clone(&retire_above_wid);
        let flush_c = Arc::clone(&flush_per_frame);
        let fb_c = Arc::clone(&cpu_fallback_needed);
        let loc_warn_c = Arc::clone(&localised_warn_logged);

        handles.push(std::thread::spawn(move || {
            if staged_ramp && wi > 1 && ramp_ms > 0 {
                std::thread::sleep(std::time::Duration::from_millis(((wi - 1) as u64) * ramp_ms));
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
            let eff_threads = if is_movie {
                (eff_threads_base * jsnap.workers_target.max(1)).min(cpu_total).max(eff_threads_base)
            } else {
                eff_threads_base
            };
            let eff_ram = if is_movie {
                (eff_ram_base * jsnap.workers_target.max(1)).min(128)
            } else {
                eff_ram_base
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
                "flush_gpu_per_frame": base_flush_per_frame,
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
            if stop_c.load(Ordering::SeqCst) {
                kill_process_tree(pid);
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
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
                let loc_warn_err = Arc::clone(&loc_warn_c);
                std::thread::spawn(move || {
                    for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                        let Some(clean) = clean_worker_log_line(&line) else {
                            continue;
                        };
                        let msg = if clean.contains("Localised file does not exist") {
                            if loc_warn_err.swap(true, Ordering::Relaxed) {
                                continue;
                            }
                            format!(
                                "[{wid_err}] Warning: Some localised cache files missing, reverting to original (repeating warnings collapsed)"
                            )
                        } else {
                            format!("[{wid_err}] {clean}")
                        };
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
                let mut last_flush_sent = base_flush_per_frame;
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
                            if is_cuda_oom_error(reason) && jsnap.use_gpu && adaptive_on {
                                fb_c.store(true, Ordering::SeqCst);
                            }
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
                        if stop_c.load(Ordering::SeqCst) || fabort_c.load(Ordering::SeqCst) {
                            if let Some(ref mut sin) = stdin {
                                let _ = writeln!(sin, "QUIT");
                            }
                            kill_process_tree(pid);
                            let _ = child.kill();
                            break;
                        }
                        let cur_flush = flush_c.load(Ordering::Relaxed);
                        if cur_flush != last_flush_sent {
                            last_flush_sent = cur_flush;
                            if let Some(ref mut sin) = stdin {
                                let _ = writeln!(sin, "SET_FLUSH {}", if cur_flush { 1 } else { 0 });
                            }
                        }
                        if cur_flush || set_c.extra.get("soft_gpu_clear").and_then(|v| v.as_bool()).unwrap_or(true) {
                            if let Some(ref mut sin) = stdin {
                                let _ = writeln!(sin, "CLEAR_GPU");
                            }
                        }
                        if (wi as u32) > ret_c.load(Ordering::Relaxed) {
                            if let Some(ref mut sin) = stdin {
                                let _ = writeln!(sin, "QUIT");
                            }
                            break;
                        }
                        let mut marked_wait = false;
                        while (wi as u32) > tgt_c.load(Ordering::Relaxed) && !stop_c.load(Ordering::Relaxed) {
                            if (wi as u32) > ret_c.load(Ordering::Relaxed) {
                                break;
                            }
                            if q_c.lock().map(|q| q.is_empty()).unwrap_or(true) {
                                break;
                            }
                            if !marked_wait {
                                marked_wait = true;
                                if let Ok(mut list) = mgr_c.jobs.lock() {
                                    if let Some(j) = list.iter_mut().find(|x| x.id == jid) {
                                        if let Some(w) = j.workers.iter_mut().find(|x| x.wid == wid) {
                                            w.state = "vram_wait".into();
                                        }
                                    }
                                }
                                upd_c();
                            }
                            std::thread::sleep(std::time::Duration::from_millis(400));
                        }
                        if (wi as u32) > ret_c.load(Ordering::Relaxed) {
                            if let Some(ref mut sin) = stdin {
                                let _ = writeln!(sin, "QUIT");
                            }
                            break;
                        }
                        if let Ok(mut list) = mgr_c.jobs.lock() {
                            if let Some(j) = list.iter_mut().find(|x| x.id == jid) {
                                if let Some(w) = j.workers.iter_mut().find(|x| x.wid == wid) {
                                    w.state = "busy".into();
                                }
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
    monitor_done.store(true, Ordering::Relaxed);
    if let Some(mh) = monitor_handle {
        let _ = mh.join();
    }
    if let Ok(mut pm) = mgr.active_pids.lock() {
        pm.remove(&job_id);
    }
    if cpu_fallback_needed.load(Ordering::Relaxed) && !stop_flag.load(Ordering::Relaxed) {
        let msg = "[VRAM Guard] CUDA OOM detected -> retrying remaining frames ONCE on CPU-only fallback worker";
        on_log(msg.into());
        let fallback_chunks: Vec<ChunkInfo> = {
            let mut rebuilt = Vec::new();
            if let Ok(mut list) = mgr.jobs.lock() {
                if let Some(j) = list.iter_mut().find(|x| x.id == job_id) {
                    j.logs.push(msg.into());
                    j.use_gpu = false;
                    let rem: Vec<i64> = j
                        .frames
                        .iter()
                        .filter(|(_, r)| r.state == "queued" || r.state == "failed")
                        .map(|(&f, _)| f)
                        .collect();
                    if !rem.is_empty() {
                        for f in &rem {
                            if let Some(fr) = j.frames.get_mut(f) {
                                fr.state = "queued".into();
                            }
                        }
                        rebuilt = RenderManager::build_chunks_for_job(j, &rem, j.chunk_size);
                        j.chunks = rebuilt.clone();
                    }
                }
            }
            rebuilt
        };
        on_update();
        if !fallback_chunks.is_empty() {
            let fb_q = Arc::new(Mutex::new(std::collections::VecDeque::from(fallback_chunks)));
            let fb_wid = "W_CPU".to_string();
            let fb_script = if !job_snap.snapshot.is_empty() && Path::new(&job_snap.snapshot).is_file() {
                job_snap.snapshot.clone()
            } else {
                job_snap.script.clone()
            };
            let write_names: Vec<&str> = job_snap.outputs.iter().map(|(n, _)| n.as_str()).collect();
            let mut cmd = silent(&job_snap.nuke_exe);
            if let Some(nuke_dir) = Path::new(&job_snap.nuke_exe).parent() {
                if nuke_dir.is_dir() {
                    cmd.current_dir(nuke_dir);
                }
            }
            cmd.arg("-i");
            if job_snap.use_nukex {
                cmd.arg("--nukex");
            }
            cmd.env("TRENDER_DISABLE_NODE_GPU", "1");
            if job_snap.proxy_mode {
                cmd.arg("-p");
            }
            let eff_threads = cpu_total.max(4);
            let opts_json = serde_json::json!({
                "proxy_mode": job_snap.proxy_mode,
                "use_local_file_cache": job_snap.use_local_file_cache,
                "auto_update_localization": job_snap.auto_update_localization,
                "local_cache_root": match std::env::consts::OS {
                    "macos" => &settings.local_cache_mac,
                    "linux" => &settings.local_cache_linux,
                    _ => &settings.local_cache_win,
                },
                "network_mount_prefixes": settings.network_mount_prefixes,
                "path_mappings": settings.extra.get("path_mappings").and_then(|v| v.as_str()).unwrap_or(""),
                "flush_gpu_per_frame": false,
            })
            .to_string();
            cmd.env("TRENDER_OPTS", opts_json);
            cmd.args(["-m", &eff_threads.to_string(), "-c", &format!("{}G", eff_ram_base.max(8)), "-t"])
                .arg(&worker_py)
                .arg(&fb_script)
                .arg(&job_snap.script)
                .arg(write_names.join("|"))
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            if let Ok(mut child) = cmd.spawn() {
                let fb_pid = child.id();
                if let Ok(mut pm) = mgr.active_pids.lock() {
                    pm.entry(job_id.clone()).or_default().push(fb_pid);
                }
                fail_abort.store(false, Ordering::SeqCst);
                let mut sin = child.stdin.take();
                if let Some(sout) = child.stdout.take() {
                    for line in BufReader::new(sout).lines().map_while(Result::ok) {
                        if stop_flag.load(Ordering::SeqCst) {
                            if let Some(ref mut s) = sin {
                                let _ = writeln!(s, "QUIT");
                            }
                            kill_process_tree(fb_pid);
                            let _ = child.kill();
                            break;
                        }
                        let Some(cmd_line) = extract_protocol_cmd(&line) else { continue };
                        if cmd_line.starts_with("READY") || cmd_line.starts_with("CHUNK ") {
                            if let Some(ch_done) = cmd_line.strip_prefix("CHUNK ") {
                                let lbl = ch_done.trim();
                                if let Ok(mut list) = mgr.jobs.lock() {
                                    if let Some(j) = list.iter_mut().find(|x| x.id == job_id) {
                                        if let Some(c) = j.chunks.iter_mut().find(|x| x.label == lbl) {
                                            c.state = "done".into();
                                        }
                                    }
                                }
                            }
                            if let Some(ch) = fb_q.lock().ok().and_then(|mut q| q.pop_front()) {
                                if let Some(ref mut s) = sin {
                                    if is_movie && !ch.frames.is_empty() {
                                        let _ = writeln!(s, "RANGE {} {} {}", ch.label, ch.frames[0], *ch.frames.last().unwrap_or(&ch.frames[0]));
                                    } else {
                                        let spec = ch.frames.iter().map(|f| f.to_string()).collect::<Vec<_>>().join(",");
                                        let _ = writeln!(s, "RENDER {} {spec}", ch.label);
                                    }
                                }
                            } else if let Some(ref mut s) = sin {
                                let _ = writeln!(s, "QUIT");
                            }
                        } else if let Some(rest) = cmd_line.strip_prefix("FRAME ") {
                            if let Some(fnum) = rest.split_whitespace().next().and_then(|s| s.parse::<i64>().ok()) {
                                if let Ok(mut list) = mgr.jobs.lock() {
                                    if let Some(j) = list.iter_mut().find(|x| x.id == job_id) {
                                        if let Some(fr) = j.frames.get_mut(&fnum) {
                                            fr.state = "done".into();
                                            fr.worker = fb_wid.clone();
                                        }
                                        j.frames_done = j.frames.values().filter(|r| r.state == "done" || r.state == "skipped").count();
                                    }
                                }
                                on_update();
                            }
                        } else if let Some(rest) = cmd_line.strip_prefix("FAIL ") {
                            let reason = rest.splitn(3, ' ').nth(2).unwrap_or("CPU fallback failed");
                            fail_abort.store(true, Ordering::SeqCst);
                            if let Ok(mut list) = mgr.jobs.lock() {
                                if let Some(j) = list.iter_mut().find(|x| x.id == job_id) {
                                    j.error = format!("CPU fallback failed: {reason}");
                                    j.logs.push(j.error.clone());
                                }
                            }
                            if let Some(ref mut s) = sin {
                                let _ = writeln!(s, "QUIT");
                            }
                            break;
                        }
                    }
                }
                let _ = child.wait();
                if let Ok(mut pm) = mgr.active_pids.lock() {
                    pm.remove(&job_id);
                }
            }
        }
    }
    let stopped = stop_flag.load(Ordering::Relaxed);
    let aborted_fail = fail_abort.load(Ordering::Relaxed);
    if let Ok(mut list) = mgr.jobs.lock() {
        if let Some(j) = list.iter_mut().find(|x| x.id == job_id) {
            if j.state == RenderState::Waiting {
                // Deliberately yielded by GPU Concurrency Guard; keep `Waiting` so auto_next resumes it.
                return;
            }
            let has_failed_frames = j.frames.values().any(|f| f.state == "failed");
            let movie_output_ok = if j.is_movie() {
                j.outputs
                    .first()
                    .map(|(_, p)| {
                        let exp = expand_frame_path(p, j.first, "main");
                        fs::metadata(Path::new(&exp)).map(|m| m.len() > 0).unwrap_or(false)
                    })
                    .unwrap_or(false)
            } else {
                true
            };
            j.state = resolve_final_job_state(
                stopped,
                aborted_fail,
                has_failed_frames,
                j.frames_done,
                j.frames_total,
                movie_output_ok,
            );
            if j.state == RenderState::Failed && j.error.is_empty() {
                j.error = if !movie_output_ok {
                    "Movie output file missing or empty".into()
                } else {
                    format!("Render incomplete: {}/{} frames completed", j.frames_done, j.frames_total)
                };
                let e_msg = j.error.clone();
                j.logs.push(format!("ERROR: {e_msg}"));
            }
            j.ended_at = Some(now_secs());
            for c in &mut j.chunks {
                if c.state == "rendering" {
                    c.state = if j.state == RenderState::Failed {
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

/// Summary returned by [`clean_job_outputs`].
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CleanOutputReport {
    pub files_removed: usize,
    pub bytes_freed: u64,
    pub elapsed_ms: u64,
    pub mode_used: String,
}

/// Summary returned by [`check_disk_space_for_job`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiskSpaceCheck {
    pub ok: bool,
    pub free_bytes: u64,
    pub required_bytes: u64,
    pub mount: String,
    pub warning: String,
}

/// True when `path` appears to live on a network/SMB share (UNC or configured mount prefix).
pub fn is_network_output_path(path: &str, network_prefixes: &str) -> bool {
    let norm = path.replace('\\', "/");
    if norm.starts_with("//") {
        return true;
    }
    let low = norm.to_ascii_lowercase();
    for raw in network_prefixes.split([',', ';', '\n']) {
        let p = raw.trim().replace('\\', "/").to_ascii_lowercase();
        if !p.is_empty() && low.starts_with(&p) {
            return true;
        }
    }
    false
}

/// Split a Nuke sequence pattern like `dir/shot_v01.####.exr` or `dir/shot_v01.%04d.exr`
/// into `(parent_dir, prefix, suffix)`.
fn split_sequence_pattern(path: &str) -> Option<(std::path::PathBuf, String, String)> {
    let p = Path::new(path);
    let fname = p.file_name()?.to_str()?;
    let parent = p.parent().map(|d| d.to_path_buf()).unwrap_or_else(|| std::path::PathBuf::from("."));

    // 1. Check `####` tokens
    if let Some(pos) = fname.find('#') {
        let end = fname[pos..].find(|c: char| c != '#').map(|o| pos + o).unwrap_or(fname.len());
        return Some((parent, fname[..pos].to_string(), fname[end..].to_string()));
    }
    // 2. Check `%0Nd` / `%d` tokens
    if let Some(pos) = fname.find('%') {
        let rest = &fname[pos + 1..];
        let digits_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
        if rest.as_bytes().get(digits_len) == Some(&b'd') {
            let end = pos + 1 + digits_len + 1;
            return Some((parent, fname[..pos].to_string(), fname[end..].to_string()));
        }
    }
    None
}

fn is_frame_token(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    let digits = s.strip_prefix('-').unwrap_or(s);
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

/// Collect output files to delete for a full re-render.
/// - `"pattern"` (default, safe): only files matching the Write node's prefix/suffix (including stale out-of-range frames & `.tmp`).
/// - `"folder_if_dedicated"`: wipes all files in the directory only when dir basename matches output stem and has no subdirs or `.nk` files.
pub fn collect_clean_targets(outputs: &[(String, String)], mode: &str) -> (Vec<std::path::PathBuf>, String) {
    let mut targets: Vec<std::path::PathBuf> = Vec::new();
    let mut seen: HashSet<std::path::PathBuf> = HashSet::new();
    let mut used_mode = "pattern".to_string();

    for (_, raw_pat) in outputs {
        let pat = raw_pat.trim();
        if pat.is_empty() {
            continue;
        }
        if is_movie_output_path(pat) {
            for cand in [std::path::PathBuf::from(pat), std::path::PathBuf::from(format!("{pat}.tmp"))] {
                if cand.is_file() && seen.insert(cand.clone()) {
                    targets.push(cand);
                }
            }
            continue;
        }
        if let Some((parent, prefix, suffix)) = split_sequence_pattern(pat) {
            if !parent.is_dir() {
                continue;
            }
            if mode == "folder_if_dedicated" {
                let dir_name = parent.file_name().and_then(|n| n.to_str()).unwrap_or("");
                let stem = prefix.trim_end_matches(['.', '_', '-']);
                if !stem.is_empty() && dir_name.eq_ignore_ascii_case(stem) {
                    if let Ok(entries) = fs::read_dir(&parent) {
                        let mut safe = true;
                        let mut all_files = Vec::new();
                        for ent in entries.flatten() {
                            let ep = ent.path();
                            if ep.is_dir() {
                                safe = false;
                                break;
                            }
                            if ep.extension().and_then(|e| e.to_str()).map(|e| e.eq_ignore_ascii_case("nk")).unwrap_or(false) {
                                safe = false;
                                break;
                            }
                            if ep.is_file() {
                                all_files.push(ep);
                            }
                        }
                        if safe {
                            used_mode = "folder_if_dedicated".to_string();
                            for f in all_files {
                                if seen.insert(f.clone()) {
                                    targets.push(f);
                                }
                            }
                            continue;
                        }
                    }
                }
            }
            let tmp_suffix = format!("{suffix}.tmp");
            if let Ok(entries) = fs::read_dir(&parent) {
                for ent in entries.flatten() {
                    let ep = ent.path();
                    if !ep.is_file() {
                        continue;
                    }
                    let Some(name) = ep.file_name().and_then(|n| n.to_str()) else {
                        continue;
                    };
                    if let Some(after_prefix) = name.strip_prefix(&prefix) {
                        let frame_part = after_prefix
                            .strip_suffix(&tmp_suffix)
                            .or_else(|| after_prefix.strip_suffix(&suffix));
                        if let Some(fp) = frame_part {
                            if is_frame_token(fp) && seen.insert(ep.clone()) {
                                targets.push(ep);
                            }
                        }
                    }
                }
            }
        } else {
            let cand = std::path::PathBuf::from(pat);
            if cand.is_file() && seen.insert(cand.clone()) {
                targets.push(cand);
            }
        }
    }
    (targets, used_mode)
}

fn is_lock_error(err: &std::io::Error) -> bool {
    err.kind() == std::io::ErrorKind::PermissionDenied || err.raw_os_error() == Some(32)
}

/// Remove old output files before a full re-render; fails fast if any file is locked by another process.
pub fn clean_job_outputs(
    outputs: &[(String, String)],
    mode: &str,
    network_prefixes: &str,
) -> Result<CleanOutputReport, String> {
    let started = std::time::Instant::now();
    let (targets, mode_used) = collect_clean_targets(outputs, mode);
    if targets.is_empty() {
        return Ok(CleanOutputReport {
            files_removed: 0,
            bytes_freed: 0,
            elapsed_ms: started.elapsed().as_millis() as u64,
            mode_used,
        });
    }
    let any_net = outputs.iter().any(|(_, p)| is_network_output_path(p, network_prefixes));
    let mut files_removed = 0usize;
    let mut bytes_freed = 0u64;

    let del_one = |p: &std::path::PathBuf| -> Result<u64, String> {
        let sz = fs::metadata(p).map(|m| m.len()).unwrap_or(0);
        match fs::remove_file(p) {
            Ok(()) => Ok(sz),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(0),
            Err(e) if is_lock_error(&e) => {
                Err(format!("Output file is locked by another process (OpenRV/Explorer): {}", p.display()))
            }
            Err(e) => Err(format!("Failed to delete {}: {e}", p.display())),
        }
    };

    if any_net {
        for p in &targets {
            bytes_freed += del_one(p)?;
            files_removed += 1;
        }
    } else {
        let results: Vec<Result<u64, String>> = targets.par_iter().map(del_one).collect();
        for r in results {
            bytes_freed += r?;
            files_removed += 1;
        }
    }

    Ok(CleanOutputReport {
        files_removed,
        bytes_freed,
        elapsed_ms: started.elapsed().as_millis() as u64,
        mode_used,
    })
}

/// Fail-fast lock check for existing movie outputs (even when pre-clean is disabled).
pub fn check_output_file_not_locked(outputs: &[(String, String)]) -> Result<(), String> {
    for (_, raw_pat) in outputs {
        let pat = raw_pat.trim();
        if !is_movie_output_path(pat) {
            continue;
        }
        let p = Path::new(pat);
        if p.is_file() {
            if let Err(e) = fs::OpenOptions::new().write(true).open(p) {
                if is_lock_error(&e) {
                    return Err(format!("Output file is locked by another process (OpenRV/Explorer): {}", p.display()));
                }
            }
        }
    }
    Ok(())
}

/// Rewrite network sequence output paths inside a snapshot `.nk` string to a local SSD stage directory.
/// Returns `(rewritten_nk_text, Vec<(staged_pattern, real_nas_pattern)>)`.
pub fn rewrite_nk_outputs_to_stage(
    nk_text: &str,
    outputs: &[(String, String)],
    stage_dir: &Path,
    network_prefixes: &str,
) -> (String, Vec<(String, String)>) {
    let mut text = nk_text.to_string();
    let mut mappings = Vec::new();
    let stage_norm = stage_dir.to_string_lossy().replace('\\', "/");
    for (_, real_pat) in outputs {
        let rp = real_pat.trim();
        if rp.is_empty() || is_movie_output_path(rp) || !is_network_output_path(rp, network_prefixes) {
            continue;
        }
        let Some(fname) = Path::new(rp).file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let staged_pat = format!("{}/{}", stage_norm.trim_end_matches('/'), fname);
        let rp_norm = rp.replace('\\', "/");
        if text.contains(&rp_norm) {
            text = text.replace(&rp_norm, &staged_pat);
            mappings.push((staged_pat, rp_norm));
        } else if text.contains(rp) {
            text = text.replace(rp, &staged_pat);
            mappings.push((staged_pat, rp.to_string()));
        }
    }
    (text, mappings)
}

/// Check free space on the output drive before starting a render job.
pub fn check_disk_space_for_job(
    output_path: &str,
    remaining_frames: usize,
    is_movie: bool,
    avg_frame_bytes_hint: Option<u64>,
) -> DiskSpaceCheck {
    let estimated = if is_movie {
        150 * 1024 * 1024u64
    } else {
        avg_frame_bytes_hint.unwrap_or(20 * 1024 * 1024u64) * (remaining_frames.max(1) as u64)
    };
    let min_needed = ((estimated as f64) * 1.15) as u64;
    let min_needed = min_needed.max(5 * 1024 * 1024 * 1024u64);

    let norm_out = output_path.replace('\\', "/").to_ascii_lowercase();
    let disks = sysinfo::Disks::new_with_refreshed_list();
    let mut best: Option<(usize, String, u64)> = None;
    for d in &disks {
        let mnt = d.mount_point().to_string_lossy().replace('\\', "/");
        let mnt_low = mnt.to_ascii_lowercase();
        if !mnt_low.is_empty() && norm_out.starts_with(&mnt_low) {
            let len = mnt_low.len();
            if best.as_ref().map(|b| len > b.0).unwrap_or(true) {
                best = Some((len, mnt, d.available_space()));
            }
        }
    }
    let Some((_, mount, free_bytes)) = best else {
        return DiskSpaceCheck {
            ok: true,
            free_bytes: 0,
            required_bytes: min_needed,
            mount: String::new(),
            warning: String::new(),
        };
    };
    if free_bytes < min_needed {
        let free_gb = free_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
        let need_gb = min_needed as f64 / (1024.0 * 1024.0 * 1024.0);
        DiskSpaceCheck {
            ok: false,
            free_bytes,
            required_bytes: min_needed,
            mount: mount.clone(),
            warning: format!("Low disk space on {mount}: {free_gb:.2} GB free, need ~{need_gb:.2} GB"),
        }
    } else {
        DiskSpaceCheck {
            ok: true,
            free_bytes,
            required_bytes: min_needed,
            mount,
            warning: String::new(),
        }
    }
}

/// Detect 0-byte, suspiciously tiny (<15% median size), or unreadable EXR frames for auto-heal.
pub fn detect_bad_exr_frames(job: &RenderJobState) -> Vec<i64> {
    if job.is_movie() {
        return Vec::new();
    }
    let mut sizes: Vec<(i64, u64, String)> = Vec::new();
    for (&f, rec) in &job.frames {
        let p = Path::new(&rec.output_path);
        let is_exr = p
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("exr"))
            .unwrap_or(false);
        if !is_exr {
            continue;
        }
        let sz = fs::metadata(p).map(|m| m.len()).unwrap_or(0);
        sizes.push((f, sz, rec.output_path.clone()));
    }
    if sizes.is_empty() {
        return Vec::new();
    }
    let mut nonzero: Vec<u64> = sizes.iter().map(|s| s.1).filter(|&b| b > 0).collect();
    let median = if nonzero.len() >= 3 {
        nonzero.sort_unstable();
        nonzero[nonzero.len() / 2]
    } else {
        0
    };
    let min_ok = if median > 0 { median * 15 / 100 } else { 0 };

    let bad: Vec<i64> = sizes
        .par_iter()
        .filter_map(|(f, sz, path_str)| {
            if *sz == 0 || (min_ok > 0 && *sz < min_ok) {
                return Some(*f);
            }
            if decode_exr_planar(Path::new(path_str), 64).is_err() {
                return Some(*f);
            }
            None
        })
        .collect();
    let mut sorted = bad;
    sorted.sort_unstable();
    sorted
}

/// Strict end-of-job state evaluation so incomplete/failed movie or sequence renders never show `Done`.
pub fn resolve_final_job_state(
    stopped: bool,
    aborted_fail: bool,
    has_failed_frames: bool,
    frames_done: usize,
    frames_total: usize,
    movie_output_ok: bool,
) -> RenderState {
    if stopped {
        RenderState::Stopped
    } else if aborted_fail || has_failed_frames || frames_done < frames_total || !movie_output_ok {
        RenderState::Failed
    } else {
        RenderState::Done
    }
}

/// Heavy `.mov` concurrency guard: if >=2 active jobs (at least one movie) stay <10% progress
/// while GPU is pinned >=98% for >=30s, return the lowest-progress job ID to yield to `Waiting`.
pub fn should_yield_heavy_concurrent_movie(
    gpu_pct: f32,
    streak_secs: u32,
    active_jobs: &[(String, bool, usize, usize)],
) -> Option<String> {
    if active_jobs.len() < 2 || gpu_pct < 98.0 || streak_secs < 30 {
        return None;
    }
    if !active_jobs.iter().any(|(_, is_mov, _, _)| *is_mov) {
        return None;
    }
    let slow_jobs: Vec<&(String, bool, usize, usize)> = active_jobs
        .iter()
        .filter(|(_, _, done, total)| (*done as f64) / ((*total).max(1) as f64) < 0.10)
        .collect();
    if slow_jobs.len() < 2 {
        return None;
    }
    slow_jobs
        .into_iter()
        .min_by(|a, b| {
            let pa = (a.2 as f64) / (a.3.max(1) as f64);
            let pb = (b.2 as f64) / (b.3.max(1) as f64);
            pa.partial_cmp(&pb).unwrap_or(std::cmp::Ordering::Equal)
        })
        .map(|x| x.0.clone())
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
            bottleneck_tag: String::new(),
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
    fn try_acquire_job_run_prevents_double_submit() {
        let mgr = Arc::new(RenderManager::new());
        {
            let g1 = mgr.acquire_job_run_guard("job-abc");
            assert!(g1.is_some());
            assert!(!mgr.try_acquire_job_run("job-abc"));
            assert!(mgr.acquire_job_run_guard("job-other").is_some());
        }
        // Dropping guard releases slot cleanly
        assert!(mgr.try_acquire_job_run("job-abc"));
        mgr.release_job_run("job-abc");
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
    fn vram_guard_hysteresis_decisions() {
        assert_eq!(evaluate_vram_guard(86.0, 85.0, 92.0, 0, 0, 4, 4), VramGuardDecision::ParkOne);
        assert_eq!(evaluate_vram_guard(93.0, 85.0, 92.0, 3, 0, 4, 4), VramGuardDecision::RetireOne);
        assert_eq!(evaluate_vram_guard(93.0, 85.0, 92.0, 3, 0, 1, 4), VramGuardDecision::Hold);
        assert_eq!(evaluate_vram_guard(65.0, 85.0, 92.0, 0, 10, 2, 4), VramGuardDecision::ResumeOne);
        assert_eq!(evaluate_vram_guard(78.0, 85.0, 92.0, 0, 20, 2, 4), VramGuardDecision::Hold);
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

        let all_frames: Vec<i64> = (1..=120).collect();
        let rebuilt = RenderManager::build_chunks_for_job(&job, &all_frames, 10);
        assert_eq!(rebuilt.len(), 1);
        assert_eq!(rebuilt[0].label, "C01");
        assert_eq!(rebuilt[0].range_text, "1-120");
    }

    #[test]
    fn heavy_movie_gpu_guard_yields_lower_progress_after_30s() {
        let jobs = vec![
            ("j1".to_string(), true, 8, 100),
            ("j2".to_string(), true, 3, 100),
        ];
        assert_eq!(should_yield_heavy_concurrent_movie(99.0, 29, &jobs), None);
        assert_eq!(should_yield_heavy_concurrent_movie(95.0, 35, &jobs), None);
        assert_eq!(should_yield_heavy_concurrent_movie(99.0, 30, &jobs), Some("j2".into()));

        let fast = vec![
            ("j1".to_string(), true, 15, 100),
            ("j2".to_string(), true, 3, 100),
        ];
        assert_eq!(should_yield_heavy_concurrent_movie(99.0, 35, &fast), None);
    }

    #[test]
    fn incomplete_render_marks_failed_not_done() {
        assert_eq!(resolve_final_job_state(false, false, false, 5, 100, true), RenderState::Failed);
        assert_eq!(resolve_final_job_state(false, false, true, 100, 100, true), RenderState::Failed);
        assert_eq!(resolve_final_job_state(false, false, false, 100, 100, false), RenderState::Failed);
        assert_eq!(resolve_final_job_state(true, false, false, 5, 100, false), RenderState::Stopped);
        assert_eq!(resolve_final_job_state(false, false, false, 100, 100, true), RenderState::Done);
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

    #[test]
    fn clean_outputs_pattern_deletes_matching_and_stale_frames_only() {
        let dir = std::env::temp_dir().join(format!("rp_clean_pat_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let f1 = dir.join("shot_v01.0001.exr");
        let f2 = dir.join("shot_v01.0025.exr"); // stale out-of-range
        let ftmp = dir.join("shot_v01.0002.exr.tmp");
        let other = dir.join("other_shot.0001.exr");
        fs::write(&f1, b"1234").unwrap();
        fs::write(&f2, b"5678").unwrap();
        fs::write(&ftmp, b"99").unwrap();
        fs::write(&other, b"keep").unwrap();

        let pat = dir.join("shot_v01.####.exr").to_string_lossy().to_string();
        let rep = clean_job_outputs(&[("W1".into(), pat)], "pattern", "").unwrap();
        assert_eq!(rep.files_removed, 3);
        assert_eq!(rep.bytes_freed, 10);
        assert_eq!(rep.mode_used, "pattern");
        assert!(!f1.exists() && !f2.exists() && !ftmp.exists());
        assert!(other.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn clean_outputs_dedicated_folder_guard_falls_back_on_shared_dir() {
        let dir = std::env::temp_dir().join(format!("rp_clean_shared_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let f1 = dir.join("shot_v01.0001.exr");
        let other = dir.join("other_shot.0001.exr");
        fs::write(&f1, b"1234").unwrap();
        fs::write(&other, b"keep").unwrap();

        let pat = dir.join("shot_v01.####.exr").to_string_lossy().to_string();
        let rep = clean_job_outputs(&[("W1".into(), pat)], "folder_if_dedicated", "").unwrap();
        assert_eq!(rep.mode_used, "pattern");
        assert!(!f1.exists());
        assert!(other.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rewrite_nk_outputs_to_stage_preserves_original_and_maps_patterns() {
        let nk = "Write {\n name W1\n file \"Y:/proj/SC01/shot_v01.####.exr\"\n}\n";
        let stage = Path::new("E:/cache/_stage/job1");
        let outputs = vec![("W1".to_string(), "Y:/proj/SC01/shot_v01.####.exr".to_string())];
        let (rewritten, mappings) = rewrite_nk_outputs_to_stage(nk, &outputs, stage, "Y:,W:");
        assert!(rewritten.contains("E:/cache/_stage/job1/shot_v01.####.exr"));
        assert!(!rewritten.contains("Y:/proj/SC01/shot_v01.####.exr"));
        assert_eq!(mappings.len(), 1);
        assert_eq!(mappings[0].1, "Y:/proj/SC01/shot_v01.####.exr");
    }

    #[test]
    fn detect_bad_exr_frames_flags_tiny_and_zero_byte_files() {
        let dir = std::env::temp_dir().join(format!("rp_heal_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let mut job = mk_job("heal1", RenderState::Done, None);
        for f in 1..=5 {
            let p = dir.join(format!("s.{f:04}.exr"));
            if f == 2 {
                fs::write(&p, b"").unwrap(); // 0 byte
            } else if f == 4 {
                fs::write(&p, b"tiny").unwrap(); // tiny (<15% median)
            } else {
                fs::write(&p, vec![0u8; 4096]).unwrap(); // fake payload (decode fails too)
            }
            job.frames.insert(
                f,
                FrameRecord {
                    frame: f,
                    state: "done".into(),
                    chunk: "C01".into(),
                    worker: "W01".into(),
                    secs: Some(0.5),
                    size_bytes: fs::metadata(&p).unwrap().len(),
                    output_path: p.to_string_lossy().into(),
                    check_frames: "ok".into(),
                    check_pixels: "—".into(),
                },
            );
        }
        let bad = detect_bad_exr_frames(&job);
        assert!(bad.contains(&2) && bad.contains(&4));
        let _ = fs::remove_dir_all(&dir);
    }
}
