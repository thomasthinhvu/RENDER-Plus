//! 3-Tier Live Nuke Hook (Tier 1 HTTP Bridge `/active-script`, Tier 2 OS Process/recent_files/Autosave Detect, Tier 3 `~/.nuke/init.py`).
use crate::core::paths::app_root;
use crate::core::process::run_text;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
use tokio::net::TcpStream;
use tokio::task::JoinSet;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveNukeSession {
    pub pid: u32,
    pub exe: String,
    pub script: String,
    pub title: String,
    pub modified: bool,
    pub port: Option<u16>,
    pub tier: String,
}

fn title_nk_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^([^\r\n/\\:\*\?<>\|]+\.nk(?:nc|ind)?)\b").expect("regex"))
}

fn cmd_nk_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?i)([A-Za-z]:[/\\][^"\r\n]+?\.nk(?:nc|ind)?|//[^"\r\n]+?\.nk(?:nc|ind)?|/[^"\r\n]+?\.nk(?:nc|ind)?)"#)
            .expect("regex")
    })
}

fn read_recent_files() -> Vec<String> {
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };
    let rf = home.join(".nuke").join("recent_files");
    let Ok(raw) = fs::read_to_string(rf) else {
        return Vec::new();
    };
    raw.lines()
        .map(|l| l.trim().trim_matches('"').replace('\\', "/"))
        .filter(|l| !l.is_empty())
        .collect()
}

fn extract_nk_from_title(title: &str) -> (Option<String>, bool) {
    let modified = title.contains("[Modified]");
    let re = title_nk_regex();
    for part in title.split(" - ") {
        let trimmed = part.trim();
        if let Some(cap) = re.captures(trimmed) {
            if let Some(m) = cap.get(1) {
                return (Some(m.as_str().trim().to_string()), modified);
            }
        }
    }
    (None, modified)
}

fn resolve_script_from_candidates(fname: Option<&str>, cmdline: &str, recent: &[String]) -> String {
    if let Some(cap) = cmd_nk_regex().captures(cmdline) {
        let p = cap.get(1).map(|m| m.as_str().replace('\\', "/")).unwrap_or_default();
        if Path::new(&p).is_file() {
            return p;
        }
    }
    if let Some(name) = fname {
        let needle = name.to_ascii_lowercase();
        for cand in recent {
            if cand.to_ascii_lowercase().ends_with(&needle) && Path::new(cand).is_file() {
                return cand.clone();
            }
        }
    }
    String::new()
}

fn parse_tasklist_csv_title(line: &str) -> Option<String> {
    let trimmed = line.trim();
    if trimmed.is_empty() || !trimmed.starts_with('"') {
        return None;
    }
    let parts: Vec<&str> = trimmed.split("\",\"").collect();
    let last = parts.last()?.trim_end_matches('"').trim();
    if last.is_empty() || last.eq_ignore_ascii_case("N/A") {
        return None;
    }
    Some(last.to_string())
}

fn get_window_title_for_pid(pid: u32) -> Option<String> {
    #[cfg(windows)]
    {
        let filter = format!("PID eq {pid}");
        let raw = run_text("tasklist", &["/V", "/FO", "CSV", "/NH", "/FI", &filter])?;
        for line in raw.lines() {
            if let Some(t) = parse_tasklist_csv_title(line) {
                return Some(t);
            }
        }
        None
    }
    #[cfg(target_os = "macos")]
    {
        let script = format!(
            "tell application \"System Events\" to get name of windows of (first process whose unix id is {pid})"
        );
        let raw = run_text("osascript", &["-e", &script])?;
        let t = raw.split(',').next().unwrap_or("").trim();
        (!t.is_empty()).then(|| t.to_string())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let pid_s = pid.to_string();
        if let Some(raw) = run_text("xdotool", &["search", "--pid", &pid_s, "--name", "."]) {
            if let Some(wid) = raw.lines().next() {
                if let Some(name) = run_text("xdotool", &["getwindowname", wid.trim()]) {
                    if !name.trim().is_empty() {
                        return Some(name.trim().to_string());
                    }
                }
            }
        }
        None
    }
}

fn is_nuke_gui_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if !lower.starts_with("nuke") {
        return false;
    }
    !(lower.contains("crash") || lower.contains("helper") || lower.contains("python"))
}

/// Probe Tier 1 Live Nuke HTTP bridges on ports `47340..=47349` concurrently with fast TCP pre-check.
pub async fn probe_tier1_bridges() -> Vec<LiveNukeSession> {
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_millis(160))
        .build()
    else {
        return Vec::new();
    };
    let mut set = JoinSet::new();
    for port in 47340..=47349u16 {
        let client_c = client.clone();
        set.spawn(async move {
            let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
            if tokio::time::timeout(Duration::from_millis(60), TcpStream::connect(addr))
                .await
                .is_err()
            {
                return None;
            }
            let url = format!("http://127.0.0.1:{port}/active-script");
            let resp = client_c.get(&url).send().await.ok()?;
            if !resp.status().is_success() {
                return None;
            }
            let val = resp.json::<serde_json::Value>().await.ok()?;
            let script = val
                .get("script")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .replace('\\', "/");
            Some(LiveNukeSession {
                pid: val.get("pid").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
                exe: val.get("nuke_exe").and_then(|v| v.as_str()).unwrap_or("Nuke").into(),
                script: script.clone(),
                title: if script.is_empty() {
                    "(Unsaved script)".into()
                } else {
                    script
                },
                modified: val.get("modified").and_then(|v| v.as_bool()).unwrap_or(false),
                port: Some(port),
                tier: "Tier 1 (Bridge)".into(),
            })
        });
    }
    let mut out = Vec::new();
    while let Some(res) = set.join_next().await {
        if let Ok(Some(session)) = res {
            out.push(session);
        }
    }
    out.sort_by_key(|s| s.port.unwrap_or(u16::MAX));
    out
}

/// Tier 2 OS fallback: detect running Nuke GUI processes natively via `sysinfo` (no PowerShell/WMI overhead).
pub fn detect_os_nuke_sessions() -> Vec<LiveNukeSession> {
    let mut out = Vec::new();
    let recent = read_recent_files();
    let mut sys = System::new();
    sys.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing()
            .with_exe(UpdateKind::Always)
            .with_cmd(UpdateKind::Always),
    );
    for (pid_obj, proc_) in sys.processes() {
        let name = proc_.name().to_string_lossy().to_string();
        if !is_nuke_gui_name(&name) {
            continue;
        }
        let pid = pid_obj.as_u32();
        let cmdline = proc_
            .cmd()
            .iter()
            .map(|a| a.to_string_lossy())
            .collect::<Vec<_>>()
            .join(" ");
        // Skip headless render workers (`-t`, `-x`, `--terminal`).
        let cmd_args: Vec<String> = proc_.cmd().iter().map(|a| a.to_string_lossy().to_string()).collect();
        if cmd_args.iter().any(|a| a == "-t" || a == "-x" || a == "--terminal" || a == "-i") {
            continue;
        }
        let exe = proc_
            .exe()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|| name.clone());
        let mut resolved = resolve_script_from_candidates(None, &cmdline, &recent);
        let mut title = String::new();
        let mut modified = false;
        if resolved.is_empty() {
            if let Some(t) = get_window_title_for_pid(pid) {
                let (fname, mod_flag) = extract_nk_from_title(&t);
                modified = mod_flag;
                resolved = resolve_script_from_candidates(fname.as_deref(), &cmdline, &recent);
                title = t;
            }
        }
        if title.is_empty() {
            title = if resolved.is_empty() { name.clone() } else { resolved.clone() };
        }
        out.push(LiveNukeSession {
            pid,
            exe,
            script: resolved,
            title,
            modified,
            port: None,
            tier: "Tier 2 (OS Detect)".into(),
        });
    }
    out.sort_by_key(|s| s.pid);
    out
}

/// Tier 3: Install `nuke.pluginAddPath(...)` into `~/.nuke/init.py` with automatic backup.
pub fn install_nuke_hook() -> Result<String, String> {
    let home = dirs::home_dir().ok_or_else(|| "Cannot locate home directory".to_string())?;
    let nuke_dir = home.join(".nuke");
    let _ = fs::create_dir_all(&nuke_dir);
    let init_py = nuke_dir.join("init.py");
    let root_norm = app_root().to_string_lossy().replace('\\', "/");
    let line = format!("nuke.pluginAddPath(\"{root_norm}\")  # RENDER+ Hook\n");

    let existing = fs::read_to_string(&init_py).unwrap_or_default();
    if existing.contains(&root_norm) {
        return Ok("RENDER+ Nuke Hook already installed in ~/.nuke/init.py".into());
    }
    if init_py.is_file() {
        let bak: PathBuf = nuke_dir.join("init.py.trender_bak");
        let _ = fs::copy(&init_py, bak);
    }
    let updated = format!("{existing}\n{line}");
    fs::write(&init_py, updated).map_err(|e| format!("write init.py failed: {e}"))?;
    Ok(format!("Installed RENDER+ Hook into {}", init_py.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_nk_filename_from_window_title() {
        let (f, m) = extract_nk_from_title("NukeX 13.0v6 - shot_010_comp_v03.nk [Modified]");
        assert_eq!(f.as_deref(), Some("shot_010_comp_v03.nk"));
        assert!(m);
        let (f2, m2) = extract_nk_from_title("DEMO_SC18_0130_Tom-comp_v03.nk - NukeX");
        assert_eq!(f2.as_deref(), Some("DEMO_SC18_0130_Tom-comp_v03.nk"));
        assert!(!m2);
    }

    #[test]
    fn parses_tasklist_csv_window_title() {
        let line = "\"Nuke13.0.exe\",\"1234\",\"Console\",\"1\",\"100,000 K\",\"Running\",\"HOST\\User\",\"0:01:00\",\"shot_010.nk - NukeX\"";
        assert_eq!(parse_tasklist_csv_title(line).as_deref(), Some("shot_010.nk - NukeX"));
        let na = "\"Nuke13.0.exe\",\"1234\",\"Console\",\"1\",\"100,000 K\",\"Running\",\"HOST\\User\",\"0:01:00\",\"N/A\"";
        assert_eq!(parse_tasklist_csv_title(na), None);
    }
}
