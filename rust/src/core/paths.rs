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

/// Atomically write UTF-8 text via a unique temporary sibling file + rename (safe under concurrent writes).
pub fn atomic_write_string(path: &Path, content: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let fname = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let tmp = path.with_file_name(format!("{fname}.{}.tmp", uuid::Uuid::new_v4().simple()));
    if let Err(e) = fs::write(&tmp, content) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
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
    parse_nuke_version_tuple(nuke_exe).map(|(maj, _)| maj)
}

/// Extract `(major, minor)` Nuke version from a path, shebang (`nuke-13.0.6.dll`), or `.nk` `version 13.0 v6` line.
pub fn parse_nuke_version_tuple(text: &str) -> Option<(u32, u32)> {
    static RE_LIB: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static RE_EXE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static RE_VER: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();

    let re_lib = RE_LIB.get_or_init(|| regex::Regex::new(r"(?i)nuke-(\d+)\.(\d+)").expect("regex"));
    if let Some(cap) = re_lib.captures(text) {
        let maj = cap.get(1)?.as_str().parse::<u32>().ok()?;
        let min = cap.get(2)?.as_str().parse::<u32>().ok()?;
        return Some((maj, min));
    }
    let re_exe = RE_EXE.get_or_init(|| regex::Regex::new(r"(?i)nuke[x]?(\d{2})(?:\.(\d+))?").expect("regex"));
    if let Some(cap) = re_exe.captures(text) {
        let maj = cap.get(1)?.as_str().parse::<u32>().ok()?;
        let min = cap.get(2).and_then(|m| m.as_str().parse::<u32>().ok()).unwrap_or(0);
        return Some((maj, min));
    }
    let re_ver = RE_VER.get_or_init(|| regex::Regex::new(r"(?i)^\s*version\s+(\d+)\.(\d+)").expect("regex"));
    if let Some(cap) = re_ver.captures(text) {
        let maj = cap.get(1)?.as_str().parse::<u32>().ok()?;
        let min = cap.get(2)?.as_str().parse::<u32>().ok()?;
        return Some((maj, min));
    }
    None
}

/// Stream only the first 8 lines of a `.nk` script to detect its saved `(major, minor)` Nuke version.
pub fn parse_nk_header_nuke_version(path: &Path) -> Option<(u32, u32)> {
    use std::io::{BufRead, BufReader};
    let file = std::fs::File::open(path).ok()?;
    let reader = BufReader::new(file);
    for line in reader.lines().take(8).map_while(Result::ok) {
        if let Some(ver) = parse_nuke_version_tuple(&line) {
            return Some(ver);
        }
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NukeResolveResult {
    pub exe: String,
    pub script_version: Option<(u32, u32)>,
    pub resolved_version: Option<(u32, u32)>,
    pub mode: String,
    pub note: String,
}

/// Pure version resolver: exact `(major, minor)` -> same `major` (highest minor) -> nearest higher `major` -> highest available.
pub fn resolve_nuke_exe_from_list(
    script_version: Option<(u32, u32)>,
    candidates: &[String],
    fallback_exe: &str,
) -> NukeResolveResult {
    let Some((req_maj, req_min)) = script_version else {
        return NukeResolveResult {
            exe: fallback_exe.to_string(),
            script_version: None,
            resolved_version: parse_nuke_version_tuple(fallback_exe),
            mode: "default".into(),
            note: String::new(),
        };
    };

    let parsed: Vec<(&String, (u32, u32))> = candidates
        .iter()
        .filter_map(|p| parse_nuke_version_tuple(p).map(|v| (p, v)))
        .collect();

    if parsed.is_empty() {
        return NukeResolveResult {
            exe: fallback_exe.to_string(),
            script_version: Some((req_maj, req_min)),
            resolved_version: parse_nuke_version_tuple(fallback_exe),
            mode: "fallback".into(),
            note: format!(
                "[Auto-Nuke] Script Nuke {req_maj}.{req_min}, no versioned Nuke configured -> using default"
            ),
        };
    }

    // 1. Exact major.minor match.
    if let Some((exe, v)) = parsed.iter().find(|(_, (mj, mn))| *mj == req_maj && *mn == req_min) {
        return NukeResolveResult {
            exe: (*exe).clone(),
            script_version: Some((req_maj, req_min)),
            resolved_version: Some(*v),
            mode: "exact".into(),
            note: format!("[Auto-Nuke] Script Nuke {req_maj}.{req_min} -> exact match Nuke {}.{}", v.0, v.1),
        };
    }

    // 2. Same major match (prefer highest minor).
    if let Some((exe, v)) = parsed
        .iter()
        .filter(|(_, (mj, _))| *mj == req_maj)
        .max_by_key(|(_, v)| *v)
    {
        return NukeResolveResult {
            exe: (*exe).clone(),
            script_version: Some((req_maj, req_min)),
            resolved_version: Some(*v),
            mode: "same_major".into(),
            note: format!("[Auto-Nuke] Script Nuke {req_maj}.{req_min} -> matched Nuke {}.{}", v.0, v.1),
        };
    }

    // 3. Nearest higher major (backward-compatible force-render, e.g., 12 -> 13 rather than 17).
    if let Some((exe, v)) = parsed
        .iter()
        .filter(|(_, (mj, _))| *mj > req_maj)
        .min_by_key(|(_, v)| *v)
    {
        return NukeResolveResult {
            exe: (*exe).clone(),
            script_version: Some((req_maj, req_min)),
            resolved_version: Some(*v),
            mode: "nearest_higher".into(),
            note: format!(
                "[Auto-Nuke] Script Nuke {req_maj}.{req_min} not configured -> force-rendering with Nuke {}.{} (backward compatible)",
                v.0, v.1
            ),
        };
    }

    // 4. Script is newer than all configured Nuke versions -> fallback to highest available + warn.
    let (exe, v) = parsed.iter().max_by_key(|(_, v)| *v).expect("non-empty");
    NukeResolveResult {
        exe: (*exe).clone(),
        script_version: Some((req_maj, req_min)),
        resolved_version: Some(*v),
        mode: "highest_fallback".into(),
        note: format!(
            "[Auto-Nuke] WARNING: Script Nuke {req_maj}.{req_min} is newer than installed Nuke -> using Nuke {}.{}",
            v.0, v.1
        ),
    }
}

/// Resolve the best Nuke executable for a `.nk` script using configured paths (fallback to auto-discovery).
pub fn resolve_nuke_exe_for_script(
    script_path: &Path,
    configured_exes: &[String],
    fallback_exe: &str,
) -> NukeResolveResult {
    let ver = parse_nk_header_nuke_version(script_path);
    let mut pool: Vec<String> = configured_exes
        .iter()
        .filter(|p| !p.trim().is_empty() && Path::new(p.trim()).is_file())
        .map(|p| p.trim().replace('\\', "/"))
        .collect();
    if pool.is_empty() {
        pool = discover_nuke_executables();
    }
    resolve_nuke_exe_from_list(ver, &pool, fallback_exe)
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
    fn parses_nk_shebang_versions_win_mac_linux() {
        assert_eq!(
            parse_nuke_version_tuple("#! C:/Program Files/Nuke13.0v6/nuke-13.0.6.dll -nx"),
            Some((13, 0))
        );
        assert_eq!(
            parse_nuke_version_tuple("#! C:/Program Files/Nuke17.0v2/nuke-17.0.2.dll -nx"),
            Some((17, 0))
        );
        assert_eq!(
            parse_nuke_version_tuple("#! /Applications/Nuke15.1v3/Nuke15.1v3.app/Contents/MacOS/libnuke-15.1.3.dylib -nx"),
            Some((15, 1))
        );
        assert_eq!(
            parse_nuke_version_tuple("#! /usr/local/Nuke14.0v5/libnuke-14.0.5.so -nx"),
            Some((14, 0))
        );
        assert_eq!(parse_nuke_version_tuple("version 12.2 v10"), Some((12, 2)));
    }

    #[test]
    fn resolves_exact_and_nearest_higher_backward_compat() {
        let cands = vec![
            "C:/Program Files/Nuke13.0v6/Nuke13.0.exe".into(),
            "C:/Program Files/Nuke17.0v2/Nuke17.0.exe".into(),
        ];
        let r13 = resolve_nuke_exe_from_list(Some((13, 0)), &cands, &cands[0]);
        assert_eq!(r13.mode, "exact");
        assert!(r13.exe.contains("Nuke13.0"));

        let r17 = resolve_nuke_exe_from_list(Some((17, 0)), &cands, &cands[0]);
        assert_eq!(r17.mode, "exact");
        assert!(r17.exe.contains("Nuke17.0"));

        let r12 = resolve_nuke_exe_from_list(Some((12, 2)), &cands, &cands[1]);
        assert_eq!(r12.mode, "nearest_higher");
        assert!(r12.exe.contains("Nuke13.0"));

        let r18 = resolve_nuke_exe_from_list(Some((18, 0)), &cands, &cands[0]);
        assert_eq!(r18.mode, "highest_fallback");
        assert!(r18.exe.contains("Nuke17.0"));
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
