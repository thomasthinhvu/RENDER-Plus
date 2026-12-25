//! Streaming pure-Rust `.nk` / `.nknc` / `.nkind` parser.
use crate::core::models::{ScriptInfo, WriteNode};
use std::collections::HashMap;
use std::fs;
use std::path::Path;

const WRITE_CLASSES: &[&str] = &[
    "Write",
    "Write2",
    "DeepWrite",
    "WriteGeo",
    "WriteGeo2",
    "WriteTank",
];
const READ_CLASSES: &[&str] = &["Read", "DeepRead", "ReadGeo", "ReadGeo2"];

fn strip_val(raw: &str) -> String {
    let mut s = raw.trim();
    if ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('{') && s.ends_with('}'))) && s.len() >= 2 {
        s = &s[1..s.len() - 1];
    }
    s.trim().to_string()
}

fn parse_bool(raw: &str) -> bool {
    matches!(strip_val(raw).to_ascii_lowercase().as_str(), "true" | "1" | "yes")
}

/// Parse a `.nk` script from text (shared by file parser and unit tests).
pub fn parse_nk_str(path: &str, content: &str, include_disabled: bool) -> ScriptInfo {
    let mut info = ScriptInfo {
        path: path.replace('\\', "/"),
        first_frame: 1,
        last_frame: 100,
        fps: 24.0,
        format: String::new(),
        writes: Vec::new(),
        reads: Vec::new(),
    };

    #[derive(Default)]
    struct Frame {
        class: String,
        knobs: HashMap<String, String>,
    }

    let mut stack: Vec<Frame> = Vec::new();
    let mut groups: Vec<String> = Vec::new();

    for line in content.lines() {
        let s = line.trim();
        if s.is_empty() || s.starts_with('#') {
            continue;
        }
        if s.ends_with('{') && !s.starts_with('{') && !s.contains("\"") {
            let cls = s[..s.len() - 1].trim().to_string();
            if cls == "Group" {
                groups.push(String::new());
            }
            stack.push(Frame {
                class: cls,
                knobs: HashMap::new(),
            });
            continue;
        }
        if s == "}" {
            if let Some(fr) = stack.pop() {
                if fr.class == "Root" {
                    if let Some(v) = fr.knobs.get("first_frame") {
                        info.first_frame = strip_val(v).parse().unwrap_or(1);
                    }
                    if let Some(v) = fr.knobs.get("last_frame") {
                        info.last_frame = strip_val(v).parse().unwrap_or(100);
                    }
                    if let Some(v) = fr.knobs.get("fps") {
                        info.fps = strip_val(v).parse().unwrap_or(24.0);
                    }
                    if let Some(v) = fr.knobs.get("format") {
                        info.format = strip_val(v);
                    }
                } else if fr.class == "Group" {
                    groups.pop();
                } else if WRITE_CLASSES.contains(&fr.class.as_str()) {
                    let short = strip_val(fr.knobs.get("name").map(String::as_str).unwrap_or(&fr.class));
                    let prefix: Vec<&str> = groups.iter().filter(|g| !g.is_empty()).map(String::as_str).collect();
                    let full_name = if prefix.is_empty() {
                        short
                    } else {
                        format!("{}.{}", prefix.join("."), short)
                    };
                    let output = strip_val(fr.knobs.get("file").map(String::as_str).unwrap_or(""))
                        .replace('\\', "/");
                    let disabled = fr.knobs.get("disable").map(|v| parse_bool(v)).unwrap_or(false);
                    let use_limit = fr.knobs.get("use_limit").map(|v| parse_bool(v)).unwrap_or(false);
                    let f1 = if use_limit {
                        fr.knobs.get("first").and_then(|v| strip_val(v).parse().ok()).unwrap_or(info.first_frame)
                    } else {
                        info.first_frame
                    };
                    let f2 = if use_limit {
                        fr.knobs.get("last").and_then(|v| strip_val(v).parse().ok()).unwrap_or(info.last_frame)
                    } else {
                        info.last_frame
                    };
                    let mut ft = strip_val(fr.knobs.get("file_type").map(String::as_str).unwrap_or(""));
                    if ft.is_empty() && !output.is_empty() {
                        ft = Path::new(&output)
                            .extension()
                            .and_then(|e| e.to_str())
                            .unwrap_or("")
                            .to_ascii_lowercase();
                    }
                    if include_disabled || !disabled {
                        info.writes.push(WriteNode {
                            name: full_name,
                            class: fr.class,
                            output,
                            file_type: ft,
                            disabled,
                            first: f1,
                            last: f2,
                        });
                    }
                } else if READ_CLASSES.contains(&fr.class.as_str()) {
                    if let Some(f) = fr.knobs.get("file") {
                        let p = strip_val(f).replace('\\', "/");
                        if !p.is_empty() {
                            info.reads.push(p);
                        }
                    }
                }
            }
            continue;
        }
        if let Some(cur) = stack.last_mut() {
            if let Some((k, v)) = s.split_once(char::is_whitespace) {
                let key = k.trim().to_string();
                let val = v.trim().to_string();
                if cur.class == "Group" && key == "name" {
                    if let Some(g) = groups.last_mut() {
                        *g = strip_val(&val);
                    }
                }
                cur.knobs.insert(key, val);
            }
        }
    }
    info.writes.sort_by_key(|a| a.name.to_lowercase());
    info
}

pub fn parse_nk_file(path: &Path, include_disabled: bool) -> Result<ScriptInfo, String> {
    let txt = fs::read_to_string(path).map_err(|e| format!("read .nk failed: {e}"))?;
    Ok(parse_nk_str(&path.to_string_lossy(), &txt, include_disabled))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_root_nested_group_writes_and_use_limit() {
        let nk = r#"
Root {
 first_frame 1001
 last_frame 1050
 fps 25
 format "1920 1080 0 0 1920 1080 1 HD_1080"
}
Read {
 file "W:/plate/plate.%04d.exr"
}
Write {
 name Write_Beauty
 file "E:/renders/shot_010.####.exr"
 file_type exr
}
Group {
 name PrecompGrp
 Write {
  name Write_Matte
  file "E:/renders/matte.%04d.png"
  use_limit true
  first 1010
  last 1020
 }
 Write {
  name Write_Off
  file "E:/renders/off.exr"
  disable true
 }
}
"#;
        let info = parse_nk_str("shot.nk", nk, false);
        assert_eq!(info.first_frame, 1001);
        assert_eq!(info.last_frame, 1050);
        assert_eq!(info.fps, 25.0);
        assert_eq!(info.reads, vec!["W:/plate/plate.%04d.exr"]);
        assert_eq!(info.writes.len(), 2);
        assert_eq!(info.writes[0].name, "PrecompGrp.Write_Matte");
        assert_eq!(info.writes[0].first, 1010);
        assert_eq!(info.writes[0].last, 1020);
        assert_eq!(info.writes[1].name, "Write_Beauty");
    }
}
