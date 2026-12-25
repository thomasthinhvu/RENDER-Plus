//! Smart 3-OS Nuke Local Cache + Full EXR Header Validation + 1-Pass Pre-Localize Auto-Heal.
use crate::engine::copy_hash::{copy_one_pass, HashKind};
use crate::engine::frame_spec::expand_frame_path;
use rayon::prelude::*;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

const EXR_MAGIC: [u8; 4] = [0x76, 0x2f, 0x31, 0x01];
static DRIVE_NET_CACHE: OnceLock<Mutex<HashMap<char, bool>>> = OnceLock::new();

/// True if `path` is a network / UNC / custom-mounted path (not a local SSD drive).
pub fn is_network_path(path: &str, extra_prefixes: &str) -> bool {
    let norm = path.trim().replace('\\', "/");
    if norm.is_empty() {
        return false;
    }
    if norm.starts_with("//") {
        return true;
    }
    for pref in extra_prefixes
        .split([';', ',', '\n'])
        .map(|s| s.trim().replace('\\', "/"))
        .filter(|s| !s.is_empty())
    {
        if norm.to_ascii_lowercase().starts_with(&pref.to_ascii_lowercase()) {
            return true;
        }
    }
    if norm.starts_with("/Volumes/") || norm.starts_with("/mnt/") || norm.starts_with("/net/") {
        return true;
    }
    #[cfg(windows)]
    {
        let bytes = norm.as_bytes();
        if bytes.len() >= 2 && bytes[1] == b':' {
            let drv = norm.chars().next().unwrap_or('C').to_ascii_uppercase();
            let cache = DRIVE_NET_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
            if let Ok(c) = cache.lock() {
                if let Some(&is_net) = c.get(&drv) {
                    return is_net;
                }
            }
            let root = format!("{drv}:\\");
            let is_net = crate::core::process::run_text(
                "powershell",
                &["-NoProfile", "-Command", &format!("(New-Object System.IO.DriveInfo('{root}')).DriveType")],
            )
            .map(|out| out.trim().eq_ignore_ascii_case("Network"))
            .unwrap_or(false);
            if let Ok(mut c) = cache.lock() {
                c.insert(drv, is_net);
            }
            return is_net;
        }
    }
    false
}

/// Map a network path to Nuke's `localCachePath` convention (`W:/a/b` -> `<root>/W_/a/b`, `//srv/a` -> `<root>/__srv/a`).
pub fn map_to_local_cache_path(raw: &str, cache_root: &str) -> String {
    let root = cache_root.trim().replace('\\', "/").trim_end_matches('/').to_string();
    let norm = raw.trim().replace('\\', "/");
    if root.is_empty() || norm.is_empty() {
        return String::new();
    }
    if let Some(rest) = norm.strip_prefix("//") {
        return format!("{root}/__{rest}");
    }
    let bytes = norm.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' {
        let drive = norm.chars().next().unwrap_or('C');
        let rest = norm[2..].trim_start_matches('/');
        return format!("{root}/{drive}_/{rest}");
    }
    if norm.starts_with('/') {
        return format!("{root}/{}", norm.trim_start_matches('/'));
    }
    String::new()
}

/// True if local frame exists, is non-empty, and (for `.exr`) starts with the OpenEXR magic header.
pub fn is_valid_local_frame(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() || meta.len() == 0 {
        return false;
    }
    if path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("exr"))
        .unwrap_or(false)
    {
        let Ok(mut fh) = File::open(path) else {
            return false;
        };
        let mut hdr = [0u8; 4];
        if fh.read_exact(&mut hdr).is_err() || hdr != EXR_MAGIC {
            return false;
        }
    }
    true
}

/// Validate every frame in `[first..=last]` on local cache and auto-heal missing/corrupt frames via 1-pass copy.
pub fn pre_localize_and_heal(
    net_pattern: &str,
    first: i64,
    last: i64,
    cache_root: &str,
    heal: bool,
) -> (usize, usize) {
    let loc_pat = map_to_local_cache_path(net_pattern, cache_root);
    if loc_pat.is_empty() {
        return (0, 0);
    }
    let frames: Vec<i64> = if expand_frame_path(net_pattern, 1, "main") == net_pattern {
        vec![1]
    } else {
        (first..=last).collect()
    };
    let results: Vec<(bool, bool)> = frames
        .par_iter()
        .map(|&fr| {
            let nf = expand_frame_path(net_pattern, fr, "main");
            let lf = expand_frame_path(&loc_pat, fr, "main");
            let lpath = Path::new(&lf);
            if is_valid_local_frame(lpath) {
                return (true, false);
            }
            if heal && Path::new(&nf).is_file() {
                let ok = copy_one_pass(Path::new(&nf), lpath, HashKind::XxHash64, None, None).is_ok()
                    && is_valid_local_frame(lpath);
                return (ok, ok);
            }
            (false, false)
        })
        .collect();

    let valid = results.iter().filter(|r| r.0).count();
    let healed = results.iter().filter(|r| r.1).count();
    (valid, healed)
}

/// Parse all network Read nodes from an `.nk` script and pre-localize/heal them in parallel via `rayon`.
pub fn pre_localize_script_reads(
    nk_path: &Path,
    first: i64,
    last: i64,
    cache_root: &str,
    extra_net_prefixes: &str,
) -> (usize, usize) {
    if cache_root.trim().is_empty() {
        return (0, 0);
    }
    let Ok(parsed) = crate::engine::nk_parser::parse_nk_file(nk_path, false) else {
        return (0, 0);
    };
    let net_reads: Vec<String> = parsed
        .reads
        .into_iter()
        .filter(|r| is_network_path(r, extra_net_prefixes))
        .collect();
    let res: Vec<(usize, usize)> = net_reads
        .par_iter()
        .map(|pat| pre_localize_and_heal(pat, first, last, cache_root, true))
        .collect();
    let total_valid = res.iter().map(|x| x.0).sum();
    let total_healed = res.iter().map(|x| x.1).sum();
    (total_valid, total_healed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_drive_unc_and_posix() {
        assert_eq!(map_to_local_cache_path("W:/Proj/a.exr", "E:/~nukecache"), "E:/~nukecache/W_/Proj/a.exr");
        assert_eq!(map_to_local_cache_path("//srv/share/a.exr", "E:/~nukecache"), "E:/~nukecache/__srv/share/a.exr");
        assert_eq!(map_to_local_cache_path("/mnt/nas/a.exr", "/tmp/cache"), "/tmp/cache/mnt/nas/a.exr");
    }

    #[test]
    fn detects_and_heals_corrupt_exr_frame() {
        let dir = std::env::temp_dir().join(format!("rp_lc_{}", uuid::Uuid::new_v4()));
        let net = dir.join("net");
        let cache = dir.join("cache");
        fs::create_dir_all(&net).unwrap();
        for fr in 1..=3 {
            let p = net.join(format!("plate.{fr:04}.exr"));
            fs::write(&p, b"\x76\x2f\x31\x01\x02\x00\x00\x00").unwrap();
        }
        let net_pat = net.join("plate.%04d.exr").to_string_lossy().replace('\\', "/");
        let loc_pat = map_to_local_cache_path(&net_pat, &cache.to_string_lossy());
        let bad_lf = expand_frame_path(&loc_pat, 2, "main");
        fs::create_dir_all(Path::new(&bad_lf).parent().unwrap()).unwrap();
        fs::write(&bad_lf, b"BAD!").unwrap();

        let (valid_no_heal, _) = pre_localize_and_heal(&net_pat, 1, 3, &cache.to_string_lossy(), false);
        assert_eq!(valid_no_heal, 0);

        let (valid_healed, healed_cnt) = pre_localize_and_heal(&net_pat, 1, 3, &cache.to_string_lossy(), true);
        assert_eq!(valid_healed, 3);
        assert_eq!(healed_cnt, 3);
        let _ = fs::remove_dir_all(dir);
    }
}
