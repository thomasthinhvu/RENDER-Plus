//! 3-Tier Live Nuke Hook (Tier 1 HTTP Bridge `/active-script`, Tier 2 OS Process/recent_files/Autosave Detect, Tier 3 `~/.nuke/init.py`).
use crate::core::paths::app_root;
use crate::core::process::run_text;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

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
    let re = Regex::new(r"(?i)^([^\r\n/\\:\*\?<>\|]+\.nk(?:nc|ind)?)\b").expect("regex");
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
    let re_cmd = Regex::new(r#"([A-Za-z]:[/\\][^"\r\n]+\.nk(?:nc|ind)?|//[^"\r\n]+\.nk(?:nc|ind)?)"#).expect("regex");
    if let Some(cap) = re_cmd.captures(cmdline) {
        let p = cap.get(1).map(|m| m.as_str().replace('\\', "/")).unwrap_or_default();
        if Path::new(&p).is_file() {
            return p;
        }
    }
    if let Some(name) = fname {
        for cand in recent {
            if cand.to_ascii_lowercase().ends_with(&name.to_ascii_lowercase()) && Path::new(cand).is_file() {
                return cand.clone();
            }
        }
    }
    String::new()
}

/// Probe Tier 1 Live Nuke HTTP bridges on ports `47340..=47349` (`/active-script`).
pub async fn probe_tier1_bridges() -> Vec<LiveNukeSession> {
    let mut out = Vec::new();
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_millis(160))
        .build()
    else {
        return out;
    };
    for port in 47340..=47349u16 {
        let url = format!("http://127.0.0.1:{port}/active-script");
        if let Ok(resp) = client.get(&url).send().await {
            if resp.status().is_success() {
                if let Ok(val) = resp.json::<serde_json::Value>().await {
                    let script = val
                        .get("script")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .replace('\\', "/");
                    out.push(LiveNukeSession {
                        pid: val.get("pid").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
                        exe: val.get("nuke_exe").and_then(|v| v.as_str()).unwrap_or("Nuke").into(),
                        script: script.clone(),
                        title: if script.is_empty() { "(Unsaved script)".into() } else { script },
                        modified: val.get("modified").and_then(|v| v.as_bool()).unwrap_or(false),
                        port: Some(port),
                        tier: "Tier 1 (Bridge)".into(),
                    });
                }
            }
        }
    }
    out
}

/// Tier 2 OS fallback: detect running Nuke GUI processes, resolve full `.nk` path via cmdline & `~/.nuke/recent_files`.
pub fn detect_os_nuke_sessions() -> Vec<LiveNukeSession> {
    let mut out = Vec::new();
    let recent = read_recent_files();
    #[cfg(windows)]
    {
        if let Some(raw) = run_text(
            "powershell",
            &[
                "-NoProfile",
                "-Command",
                "$procs = Get-CimInstance Win32_Process -Filter \"Name like 'Nuke%'\" | Select-Object ProcessId,Name,CommandLine; $ui = Get-Process | Where-Object {$_.ProcessName -match '^Nuke'} | Select-Object Id,MainWindowTitle; foreach($p in $procs){ $t = ($ui | Where-Object {$_.Id -eq $p.ProcessId} | Select-Object -First 1 -ExpandProperty MainWindowTitle); if($t){ \"$($p.ProcessId)|$($p.Name)|$t|$($p.CommandLine)\" } }",
            ],
        ) {
            for line in raw.lines() {
                let p: Vec<&str> = line.splitn(4, '|').collect();
                if p.len() >= 3 {
                    let pid: u32 = p[0].trim().parse().unwrap_or(0);
                    let exe = p[1].trim().to_string();
                    let title = p[2].trim().to_string();
                    let cmdline = p.get(3).copied().unwrap_or("");
                    if pid > 0 && !title.is_empty() {
                        let (fname, modified) = extract_nk_from_title(&title);
                        let resolved = resolve_script_from_candidates(fname.as_deref(), cmdline, &recent);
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
                }
            }
        }
    }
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
}
