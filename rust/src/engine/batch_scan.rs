//! Parallel filename-only `.nk` Batch Shot Scanner, CSV Index Cache, Version Grouping & Multi-Keyword Filter.
use rayon::prelude::*;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;
use walkdir::WalkDir;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScannedScript {
    pub shot: String,
    pub task: String,
    pub artist: String,
    pub version: u32,
    pub path: String,
    pub mtime: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupedShotRow {
    pub shot: String,
    pub selected_version: u32,
    pub selected_path: String,
    pub versions: Vec<ScannedScript>,
}

const SKIP_TOKENS: &[&str] = &["autosave", "bak", "bckp", "~", "snapshot_"];

/// Strict `*_v##.nk` filename-only matcher (0 `.nk` file reads).
pub fn parse_shot_filename(path: &Path) -> Option<ScannedScript> {
    let fname = path.file_name()?.to_str()?;
    let low = fname.to_ascii_lowercase();
    if !low.ends_with(".nk") && !low.ends_with(".nknc") && !low.ends_with(".nkind") {
        return None;
    }
    if SKIP_TOKENS.iter().any(|t| low.contains(t)) {
        return None;
    }
    let stem = path.file_stem()?.to_str()?;
    let re = Regex::new(r"^(?P<shot>.+?)_v(?P<ver>\d{1,4})$").ok()?;
    let cap = re.captures(stem)?;
    let full_prefix = cap.name("shot")?.as_str();
    let ver: u32 = cap.name("ver")?.as_str().parse().ok()?;

    let mut shot = full_prefix.to_string();
    let mut task = String::new();
    let mut artist = String::new();
    if let Some((left, right)) = full_prefix.rsplit_once('_') {
        shot = left.to_string();
        if let Some((art, tsk)) = right.split_once('-') {
            artist = art.to_string();
            task = tsk.to_string();
        } else {
            task = right.to_string();
        }
    }
    let mtime = fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);

    Some(ScannedScript {
        shot,
        task,
        artist,
        version: ver,
        path: path.to_string_lossy().replace('\\', "/"),
        mtime,
    })
}

/// Scan multiple root folders in parallel without opening any `.nk` file.
pub fn scan_nk_folders(roots: &[String]) -> Vec<ScannedScript> {
    let files: Vec<_> = roots
        .iter()
        .flat_map(|r| {
            WalkDir::new(r)
                .into_iter()
                .filter_map(Result::ok)
                .filter(|e| e.file_type().is_file())
        })
        .map(|e| e.into_path())
        .collect();

    files.par_iter().filter_map(|p| parse_shot_filename(p)).collect()
}

/// Group all versions into 1 row per shot, defaulting `selected_version` to the highest version.
pub fn group_latest_versions(items: Vec<ScannedScript>) -> Vec<GroupedShotRow> {
    let mut by_shot: BTreeMap<String, Vec<ScannedScript>> = BTreeMap::new();
    for it in items {
        by_shot.entry(it.shot.clone()).or_default().push(it);
    }
    by_shot
        .into_iter()
        .map(|(shot, mut versions)| {
            versions.sort_by_key(|a| std::cmp::Reverse(a.version));
            let top = versions.first().cloned().expect("non-empty group");
            GroupedShotRow {
                shot,
                selected_version: top.version,
                selected_path: top.path,
                versions,
            }
        })
        .collect()
}

/// Comma-separated multi-keyword + `*` wildcard filter (e.g. `R1,tom`).
pub fn matches_search_query(haystack: &str, query: &str) -> bool {
    let h = haystack.to_ascii_lowercase();
    let terms: Vec<&str> = query.split(',').map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
    if terms.is_empty() {
        return true;
    }
    terms.iter().all(|term| {
        let pat = regex::escape(&term.to_ascii_lowercase()).replace(r"\*", ".*");
        Regex::new(&pat).map(|re| re.is_match(&h)).unwrap_or(false)
    })
}

/// Save/load fast CSV index cache (`shot,task,artist,version,mtime,path`).
pub fn save_csv_index(csv_path: &Path, rows: &[ScannedScript]) -> Result<(), String> {
    if let Some(parent) = csv_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let mut out = String::from("shot,task,artist,version,mtime,path\n");
    for r in rows {
        out.push_str(&format!(
            "{},{},{},{},{},{}\n",
            r.shot.replace(',', " "),
            r.task.replace(',', " "),
            r.artist.replace(',', " "),
            r.version,
            r.mtime,
            r.path
        ));
    }
    fs::write(csv_path, out).map_err(|e| format!("write csv failed: {e}"))
}

pub fn load_csv_index(csv_path: &Path) -> HashMap<String, ScannedScript> {
    let mut map = HashMap::new();
    let Ok(raw) = fs::read_to_string(csv_path) else {
        return map;
    };
    for line in raw.lines().skip(1) {
        let parts: Vec<&str> = line.splitn(6, ',').collect();
        if parts.len() == 6 {
            let item = ScannedScript {
                shot: parts[0].to_string(),
                task: parts[1].to_string(),
                artist: parts[2].to_string(),
                version: parts[3].parse().unwrap_or(1),
                mtime: parts[4].parse().unwrap_or(0),
                path: parts[5].to_string(),
            };
            map.insert(item.path.clone(), item);
        }
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_strict_shot_filenames_and_groups_highest_version() {
        assert!(parse_shot_filename(Path::new("DEMO_SC01_0010_Tom-comp_v01.nk.autosave")).is_none());
        assert!(parse_shot_filename(Path::new("snapshot_DEMO_SC01_0010_v01.nk")).is_none());
        let v1 = parse_shot_filename(Path::new("DEMO_SC01_0010_Tom-comp_v01.nk")).unwrap();
        let v3 = parse_shot_filename(Path::new("DEMO_SC01_0010_Tom-comp_v03.nk")).unwrap();
        assert_eq!(v1.artist, "Tom");
        assert_eq!(v1.task, "comp");
        let grouped = group_latest_versions(vec![v1, v3]);
        assert_eq!(grouped.len(), 1);
        assert_eq!(grouped[0].selected_version, 3);
    }

    #[test]
    fn multi_keyword_search_works() {
        assert!(matches_search_query("R1_SC01_0010_Tom-comp_v03.nk", "R1, tom"));
        assert!(!matches_search_query("R2_SC01_0010_Tom-comp_v03.nk", "R1, tom"));
    }
}
