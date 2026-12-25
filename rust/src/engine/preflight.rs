//! Pre-Flight Validator, Heavy Temporal/GPU Node Detector & Write Mismatch Auto-Fix Guard.
use crate::engine::frame_spec::expand_frame_path;
use crate::engine::nk_parser::parse_nk_file;
use rayon::prelude::*;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

const HEAVY_NODES: &[&str] = &["NeatVideo", "OFlow", "Kronos", "MotionBlur", "VectorGenerator"];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WriteMismatch {
    pub write_name: String,
    pub current_output: String,
    pub suggested_output: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreflightResult {
    pub ok: bool,
    pub missing_reads: Vec<String>,
    pub heavy_nodes: Vec<String>,
    pub write_mismatches: Vec<WriteMismatch>,
    pub warnings: Vec<String>,
}

/// Extract canonical shot & version tokens from a `.nk` stem (e.g. `PROJ_SC01_0010_comp_v03` -> `("PROJ_SC01_0010", 3)`).
pub fn extract_shot_and_ver(stem: &str) -> (String, Option<u32>) {
    let re_ver = Regex::new(r"(?i)_v(\d{1,4})\b").expect("regex");
    let ver = re_ver
        .captures(stem)
        .and_then(|c| c.get(1))
        .and_then(|m| m.as_str().parse::<u32>().ok());
    let re_shot = Regex::new(r"^([A-Za-z0-9]+_[A-Za-z0-9]+_\d{2,5})").expect("regex");
    let shot = re_shot
        .captures(stem)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
        .unwrap_or_else(|| stem.to_string());
    (shot, ver)
}

/// Detect Write nodes whose output path references a different shot or older version than `.nk`.
pub fn check_output_mismatches(script_path: &str, writes: &[(String, String)]) -> Vec<WriteMismatch> {
    let stem = Path::new(script_path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    let (shot, ver) = extract_shot_and_ver(stem);
    let re_any_shot = Regex::new(r"([A-Za-z0-9]+_[A-Za-z0-9]+_\d{2,5})").expect("regex");
    let re_any_ver = Regex::new(r"(?i)_v(\d{1,4})\b").expect("regex");
    let mut out = Vec::new();

    for (wname, out_path) in writes {
        let mut suggested = out_path.clone();
        let mut reasons = Vec::new();
        if let Some(cap) = re_any_shot.captures(&suggested) {
            let found_shot = cap.get(1).map(|m| m.as_str().to_string()).unwrap_or_default();
            if !found_shot.eq_ignore_ascii_case(&shot) && !shot.is_empty() {
                suggested = suggested.replace(&found_shot, &shot);
                reasons.push(format!("wrong shot ({found_shot} != {shot})"));
            }
        }
        if let Some(target_v) = ver {
            if let Some(cap) = re_any_ver.captures(&suggested) {
                let found_str = cap.get(1).map(|m| m.as_str().to_string()).unwrap_or_default();
                if let Ok(fv) = found_str.parse::<u32>() {
                    if fv != target_v {
                        let pad = found_str.len().max(2);
                        let old_tok = format!("_v{found_str}");
                        let new_tok = format!("_v{target_v:0pad$}");
                        suggested = suggested.replace(&old_tok, &new_tok);
                        reasons.push(format!("wrong version (v{fv:0pad$} != v{target_v:0pad$})"));
                    }
                }
            }
        }
        if !reasons.is_empty() {
            out.push(WriteMismatch {
                write_name: wname.clone(),
                current_output: out_path.clone(),
                suggested_output: suggested,
                reason: reasons.join(", "),
            });
        }
    }
    out
}

/// Patch Write `file` path in a `.nk` script on disk (creating `.autofix_bak` backup if requested).
pub fn patch_write_file_in_nk(
    nk_path: &Path,
    old_out: &str,
    new_out: &str,
    make_backup: bool,
) -> Result<bool, String> {
    let raw = fs::read_to_string(nk_path).map_err(|e| format!("read failed: {e}"))?;
    if !raw.contains(old_out) {
        return Ok(false);
    }
    if make_backup {
        let bak = Path::new(&format!("{}.autofix_bak", nk_path.display())).to_path_buf();
        if !bak.exists() {
            let _ = fs::copy(nk_path, bak);
        }
    }
    let updated = raw.replace(old_out, new_out);
    fs::write(nk_path, updated).map_err(|e| format!("write failed: {e}"))?;
    Ok(true)
}

/// Run parallel Pre-Flight check on `.nk` script (missing Read media, heavy GPU/temporal nodes, Write mismatch).
pub fn validate_nk_script(script_path: &Path, first: i64, last: i64) -> PreflightResult {
    let mut res = PreflightResult {
        ok: true,
        missing_reads: Vec::new(),
        heavy_nodes: Vec::new(),
        write_mismatches: Vec::new(),
        warnings: Vec::new(),
    };
    let raw = match fs::read_to_string(script_path) {
        Ok(s) => s,
        Err(e) => {
            res.ok = false;
            res.warnings.push(format!("Cannot read script: {e}"));
            return res;
        }
    };
    for node in HEAVY_NODES {
        if raw.contains(node) {
            res.heavy_nodes.push((*node).to_string());
        }
    }
    if !res.heavy_nodes.is_empty() {
        res.warnings.push(format!(
            "Heavy GPU/Temporal nodes detected ({}) — Smart Hardware Plan recommended.",
            res.heavy_nodes.join(", ")
        ));
    }

    if let Ok(parsed) = parse_nk_file(script_path, false) {
        let sample = first.max(parsed.first_frame);
        let missing: Vec<String> = parsed
            .reads
            .par_iter()
            .filter_map(|pat| {
                let p = expand_frame_path(pat, sample.min(last), "main");
                if Path::new(&p).is_file() || Path::new(pat).is_file() {
                    None
                } else {
                    Some(p)
                }
            })
            .collect();
        res.missing_reads = missing;
        let writes: Vec<(String, String)> =
            parsed.writes.into_iter().map(|w| (w.name, w.output)).collect();
        res.write_mismatches = check_output_mismatches(&script_path.to_string_lossy(), &writes);
    }
    res.ok = res.missing_reads.is_empty() && res.write_mismatches.is_empty();
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catches_write_mismatch_and_ignores_matching() {
        let bad = check_output_mismatches(
            "D:/shots/DEMO_SC01_0020_comp_v03.nk",
            &[("Write1".into(), "E:/out/DEMO_SC01_0010_comp_v02.%04d.exr".into())],
        );
        assert_eq!(bad.len(), 1);
        assert_eq!(bad[0].suggested_output, "E:/out/DEMO_SC01_0020_comp_v03.%04d.exr");

        let good = check_output_mismatches(
            "D:/shots/DEMO_SC01_0020_comp_v03.nk",
            &[("Write1".into(), "E:/out/DEMO_SC01_0020_comp_v03.%04d.exr".into())],
        );
        assert!(good.is_empty());
    }
}
