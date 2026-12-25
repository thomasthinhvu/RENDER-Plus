//! Frame range specification parser (`1-100x2,105`), pattern expansion, and disk scan.
use regex::Regex;
use std::collections::BTreeSet;
use std::path::Path;

/// Parse frame range specification like `1-5,10-20x2` into sorted unique frames.
pub fn parse_frames(spec: &str) -> Vec<i64> {
    let mut set = BTreeSet::new();
    for tok in spec.split([',', ' ']).map(|s| s.trim()).filter(|s| !s.is_empty()) {
        let (range_part, step) = if let Some((r, st)) = tok.split_once('x') {
            (r, st.trim().parse::<i64>().unwrap_or(1).max(1))
        } else {
            (tok, 1)
        };
        if let Some((a, b)) = range_part.split_once('-') {
            if let (Ok(mut s), Ok(mut e)) = (a.trim().parse::<i64>(), b.trim().parse::<i64>()) {
                if e < s {
                    std::mem::swap(&mut s, &mut e);
                }
                let mut cur = s;
                while cur <= e {
                    set.insert(cur);
                    cur += step;
                }
            }
        } else if let Ok(v) = range_part.parse::<i64>() {
            set.insert(v);
        }
    }
    set.into_iter().collect()
}

/// Expand `%04d`, `####`, `%V`, `%v` for a concrete frame and view.
pub fn expand_frame_path(pattern: &str, frame: i64, view: &str) -> String {
    let mut s = pattern.replace("%V", view);
    let short_v = view.chars().next().map(|c| c.to_string()).unwrap_or_default();
    s = s.replace("%v", &short_v);

    let re_pct = Regex::new(r"%0?(\d*)d").expect("valid regex");
    if let Some(cap) = re_pct.captures(&s) {
        let pad: usize = cap.get(1).and_then(|m| m.as_str().parse().ok()).unwrap_or(1);
        let rep = format!("{frame:0pad$}");
        return re_pct.replace(&s, rep.as_str()).to_string();
    }
    let re_hash = Regex::new(r"(#+)").expect("valid regex");
    if let Some(cap) = re_hash.captures(&s) {
        let pad = cap.get(1).map(|m| m.as_str().len()).unwrap_or(1);
        let rep = format!("{frame:0pad$}");
        return re_hash.replace(&s, rep.as_str()).to_string();
    }
    s
}

/// Check if an output frame exists on disk and is non-empty.
pub fn frame_exists_nonempty(pattern: &str, frame: i64) -> bool {
    let p = expand_frame_path(pattern, frame, "main");
    std::fs::metadata(Path::new(&p)).map(|m| m.is_file() && m.len() > 0).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_stepped_ranges() {
        assert_eq!(parse_frames("1-5x2, 8"), vec![1, 3, 5, 8]);
    }

    #[test]
    fn expands_printf_and_hashes() {
        assert_eq!(
            expand_frame_path("E:/out/%V/shot.%04d.exr", 42, "left"),
            "E:/out/left/shot.0042.exr"
        );
        assert_eq!(
            expand_frame_path("E:/out/shot.###.exr", 7, "main"),
            "E:/out/shot.007.exr"
        );
    }
}
