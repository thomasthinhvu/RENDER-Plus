//! Portable paths, Nuke/OpenRV/FFmpeg/Data Kitsu Tools discovery, and cross-OS path mapping.
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

/// Return the portable RENDER+ root (where `TRender.py` / `settings/` live).
pub fn app_root() -> PathBuf {
    if let Ok(env_dir) = env::var("TRENDER_ROOT") {
        let p = PathBuf::from(env_dir);
        if p.is_dir() {
            return p;
        }
    }
    if let Ok(exe) = env::current_exe() {
        for anc in exe.ancestors().skip(1) {
            if anc.join("TRender.py").is_file() || anc.join("trender_worker.py").is_file() {
                return anc.to_path_buf();
            }
        }
    }
    if let Ok(cwd) = env::current_dir() {
        for anc in cwd.ancestors() {
            if anc.join("TRender.py").is_file() || anc.join("trender_worker.py").is_file() {
                return anc.to_path_buf();
            }
        }
        return cwd;
    }
    PathBuf::from(".")
}

pub fn settings_dir() -> PathBuf {
    if let Ok(v) = env::var("TRENDER_SETTINGS_DIR") {
        if !v.trim().is_empty() {
            return PathBuf::from(v);
        }
    }
    let d = app_root().join("settings");
    let _ = fs::create_dir_all(&d);
    d
}

pub fn settings_file() -> PathBuf {
    settings_dir().join("settings.json")
}

pub fn kitsu_auth_file() -> PathBuf {
    settings_dir().join("kitsu_auth.json")
}

pub fn queue_file() -> PathBuf {
    settings_dir().join("queue.json")
}

pub fn presets_file() -> PathBuf {
    settings_dir().join("presets.json")
}

pub fn session_file() -> PathBuf {
    settings_dir().join("session.json")
}

/// Atomically write UTF-8 text via a temporary sibling file + rename.
pub fn atomic_write_string(path: &Path, content: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, content)?;
    fs::rename(&tmp, path)
}

pub fn log_dir() -> PathBuf {
    let d = app_root().join("log");
    let _ = fs::create_dir_all(&d);
    d
}

pub fn live_bridge_dir() -> PathBuf {
    let d = app_root().join("live_bridge");
    let _ = fs::create_dir_all(&d);
    d
}

/// Discover Foundry Nuke 12–18 executables, excluding `crashfeedback`.
pub fn discover_nuke_executables() -> Vec<String> {
    let mut found = Vec::new();
    #[cfg(windows)]
    {
        for base in [r"C:\Program Files", r"C:\Program Files (x86)", r"D:\Program Files"] {
            let bp = Path::new(base);
            if let Ok(entries) = fs::read_dir(bp) {
                for ent in entries.flatten() {
                    let name = ent.file_name().to_string_lossy().to_string();
                    if !name.to_ascii_lowercase().starts_with("nuke") {
                        continue;
                    }
                    if let Ok(sub) = fs::read_dir(ent.path()) {
                        for f in sub.flatten() {
                            let fnm = f.file_name().to_string_lossy().to_string();
                            let low = fnm.to_ascii_lowercase();
                            if low.starts_with("nuke")
                                && low.ends_with(".exe")
                                && !low.contains("crashfeedback")
                                && !low.contains("python")
                            {
                                found.push(f.path().to_string_lossy().replace('\\', "/"));
                            }
                        }
                    }
                }
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(entries) = fs::read_dir("/Applications") {
            for ent in entries.flatten() {
                let name = ent.file_name().to_string_lossy().to_string();
                if name.starts_with("Nuke") {
                    let macos_dir = ent.path().join("Contents").join("MacOS");
                    if let Ok(sub) = fs::read_dir(macos_dir) {
                        for f in sub.flatten() {
                            let fnm = f.file_name().to_string_lossy().to_string();
                            if fnm.starts_with("Nuke") && !fnm.to_ascii_lowercase().contains("crashfeedback") {
                                found.push(f.path().to_string_lossy().to_string());
                            }
                        }
                    }
                }
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        for base in ["/usr/local", "/opt"] {
            if let Ok(entries) = fs::read_dir(base) {
                for ent in entries.flatten() {
                    let name = ent.file_name().to_string_lossy().to_string();
                    if name.starts_with("Nuke") {
                        if let Ok(sub) = fs::read_dir(ent.path()) {
                            for f in sub.flatten() {
                                let fnm = f.file_name().to_string_lossy().to_string();
                                if fnm.starts_with("Nuke") && !fnm.to_ascii_lowercase().contains("crashfeedback") {
                                    found.push(f.path().to_string_lossy().to_string());
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    found.sort();
    found.dedup();
    found
}

/// Extract major Nuke version from executable path (e.g. `Nuke13.0v6` -> 13).
pub fn nuke_major_version(nuke_exe: &str) -> Option<u32> {
    let re = regex::Regex::new(r"(?i)nuke[x]?(\d{2})").ok()?;
    re.captures(nuke_exe)?.get(1)?.as_str().parse::<u32>().ok()
}

/// Discover OpenRV executables on the host.
pub fn discover_openrv() -> Vec<String> {
    let mut out = Vec::new();
    #[cfg(windows)]
    {
        for p in [
            r"C:\Program Files\OpenRV\bin\rv.exe",
            r"C:\Program Files\ShotGrid\RV\bin\rv.exe",
            r"C:\Program Files\Tweak\RV\bin\rv.exe",
        ] {
            if Path::new(p).is_file() {
                out.push(p.replace('\\', "/"));
            }
        }
    }
    out
}

/// Discover `ffmpeg` binary (system PATH or sibling KPM/JKrender lib).
pub fn find_ffmpeg() -> Option<String> {
    let root = app_root();
    let candidates = [
        root.join("lib").join("ffmpeg.exe"),
        root.join("..").join("Kitsu-Data-tools2.0").join("ffmpeg.exe"),
        root.join("..").join("KITSU-PROJECT-manager").join("KPM 1.0").join("Tools").join("ffmpeg.exe"),
    ];
    for c in candidates {
        if c.is_file() {
            return Some(c.to_string_lossy().replace('\\', "/"));
        }
    }
    if crate::core::process::run_text("ffmpeg", &["-version"]).is_some() {
        return Some("ffmpeg".into());
    }
    None
}

/// Translate a path across `win | mac | linux` using semicolon/newline-separated rules.
pub fn translate_path_for_os(path: &str, path_mappings: &str, target_os: &str) -> String {
    let norm = path.replace('\\', "/");
    let col = match target_os.to_ascii_lowercase().as_str() {
        "win" | "windows" => 0,
        "mac" | "darwin" | "macos" => 1,
        _ => 2,
    };
    for line in path_mappings.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = trimmed.split('|').map(|s| s.trim()).collect();
        if parts.len() < 3 {
            continue;
        }
        let dst_prefix = parts[col].replace('\\', "/").trim_end_matches('/').to_string();
        if dst_prefix.is_empty() {
            continue;
        }
        for src_raw in &parts {
            let src_prefix = src_raw.replace('\\', "/").trim_end_matches('/').to_string();
            if src_prefix.is_empty() {
                continue;
            }
            if norm.to_ascii_lowercase().starts_with(&src_prefix.to_ascii_lowercase()) {
                let rest = &norm[src_prefix.len()..];
                if rest.is_empty() || rest.starts_with('/') {
                    return format!("{dst_prefix}{rest}");
                }
            }
        }
    }
    norm
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nuke_major_parses_12_to_18() {
        assert_eq!(nuke_major_version("C:/Program Files/Nuke13.0v6/Nuke13.0.exe"), Some(13));
        assert_eq!(nuke_major_version("/Applications/Nuke17.0v2/NukeX17.0"), Some(17));
        assert_eq!(nuke_major_version("C:/Program Files/Nuke12.0v6/Nuke12.0.exe"), Some(12));
    }

    #[test]
    fn cross_os_mapping_works() {
        let rules = "W:/Projects | /Volumes/Projects | /mnt/projects\nY:/ | /Volumes/Y | /mnt/y";
        assert_eq!(
            translate_path_for_os(r"W:\Projects\Film\shot.nk", rules, "linux"),
            "/mnt/projects/Film/shot.nk"
        );
        assert_eq!(
            translate_path_for_os("/Volumes/Projects/Film/shot.nk", rules, "win"),
            "W:/Projects/Film/shot.nk"
        );
    }
}
