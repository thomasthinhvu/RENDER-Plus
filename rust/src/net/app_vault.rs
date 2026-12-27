//! Pure-Rust AppVault In-App Update client (HMAC-SHA256 + 60s ticket + SHA-256 verify + versioned download).
use crate::core::paths::app_root;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VaultConfig {
    #[serde(rename = "serverUrl")]
    pub server_url: String,
    #[serde(rename = "appId")]
    pub app_id: String,
    #[serde(rename = "appSecret")]
    pub app_secret: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateCheckResult {
    pub ok: bool,
    pub update_available: bool,
    pub current_version: String,
    pub latest_version: String,
    pub changelog: String,
    pub artifact_filename: String,
    pub artifact_sha256: String,
    pub artifact_size_bytes: u64,
    pub error: String,
}

/// Pure safe RFC 2104 HMAC-SHA256 returning lowercase hex digest (zero extra crates).
pub fn hmac_sha256_hex(secret: &[u8], message: &[u8]) -> String {
    const BLOCK_SIZE: usize = 64;
    let mut key_block = [0u8; BLOCK_SIZE];
    if secret.len() > BLOCK_SIZE {
        let h = Sha256::digest(secret);
        key_block[..h.len()].copy_from_slice(&h);
    } else {
        key_block[..secret.len()].copy_from_slice(secret);
    }
    let mut ipad = [0x36u8; BLOCK_SIZE];
    let mut opad = [0x5cu8; BLOCK_SIZE];
    for i in 0..BLOCK_SIZE {
        ipad[i] ^= key_block[i];
        opad[i] ^= key_block[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(message);
    let inner_hash = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    let out = outer.finalize();
    let mut hex = String::with_capacity(64);
    for b in out {
        hex.push_str(&format!("{b:02x}"));
    }
    hex
}

pub fn build_signed_headers(app_id: &str, app_secret: &str, method: &str, pathname: &str) -> Vec<(String, String)> {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
        .to_string();
    let nonce = Uuid::new_v4().simple().to_string();
    let canonical = format!("{}\n{}\n{}\n{}", method.to_ascii_uppercase(), pathname, ts, nonce);
    let sig = hmac_sha256_hex(app_secret.as_bytes(), canonical.as_bytes());
    vec![
        ("X-App-Id".into(), app_id.to_string()),
        ("X-Timestamp".into(), ts),
        ("X-Nonce".into(), nonce),
        ("X-Signature".into(), sig),
    ]
}

/// Numeric dot-separated semver tuple (strips leading `v`/`V` and prerelease suffix).
pub fn parse_semver(v: &str) -> Vec<u32> {
    v.trim()
        .trim_start_matches(|c| c == 'v' || c == 'V')
        .split('-')
        .next()
        .unwrap_or("0")
        .split('.')
        .map(|p| p.parse::<u32>().unwrap_or(0))
        .collect()
}

pub fn is_newer_version(latest: &str, current: &str) -> bool {
    let a = parse_semver(latest);
    let b = parse_semver(current);
    let len = a.len().max(b.len());
    for i in 0..len {
        let av = *a.get(i).unwrap_or(&0);
        let bv = *b.get(i).unwrap_or(&0);
        if av != bv {
            return av > bv;
        }
    }
    false
}

pub fn load_vault_config() -> Option<VaultConfig> {
    let path = dirs::home_dir()?.join(".app-vault").join("config.json");
    let raw = fs::read_to_string(path).ok()?;
    serde_json::from_str::<VaultConfig>(&raw).ok()
}

fn current_platform_name() -> &'static str {
    match std::env::consts::OS {
        "windows" => "windows",
        "macos" => "macos",
        _ => "linux",
    }
}

fn pick_matching_artifact<'a>(artifacts: &'a [Value], platform: &str) -> Option<&'a Value> {
    artifacts
        .iter()
        .find(|a| a.get("platform").and_then(|v| v.as_str()) == Some(platform))
        .or_else(|| {
            if platform == "linux" {
                artifacts.iter().find(|a| {
                    a.get("filename")
                        .and_then(|v| v.as_str())
                        .map(|f| f.ends_with(".tar.gz") || f.ends_with(".AppImage"))
                        .unwrap_or(false)
                })
            } else {
                None
            }
        })
        .or_else(|| artifacts.first())
}

pub async fn check_for_update(app_name: &str, current_version: &str) -> UpdateCheckResult {
    let Some(cfg) = load_vault_config() else {
        return UpdateCheckResult {
            ok: false,
            update_available: false,
            current_version: current_version.into(),
            latest_version: String::new(),
            changelog: String::new(),
            artifact_filename: String::new(),
            artifact_sha256: String::new(),
            artifact_size_bytes: 0,
            error: "Missing ~/.app-vault/config.json".into(),
        };
    };
    let Ok(client) = reqwest::Client::builder().timeout(Duration::from_secs(12)).build() else {
        return UpdateCheckResult {
            ok: false,
            update_available: false,
            current_version: current_version.into(),
            latest_version: String::new(),
            changelog: String::new(),
            artifact_filename: String::new(),
            artifact_sha256: String::new(),
            artifact_size_bytes: 0,
            error: "Failed to build HTTP client".into(),
        };
    };
    let pathname = "/DATA/api/v1/manifest";
    let url = format!("{}{}", cfg.server_url.trim_end_matches('/'), pathname);
    let mut req = client.get(url);
    for (k, v) in build_signed_headers(&cfg.app_id, &cfg.app_secret, "GET", pathname) {
        req = req.header(k, v);
    }
    let resp = match req.send().await {
        Ok(r) if r.status().is_success() => r,
        Ok(r) => {
            return UpdateCheckResult {
                ok: false,
                update_available: false,
                current_version: current_version.into(),
                latest_version: String::new(),
                changelog: String::new(),
                artifact_filename: String::new(),
                artifact_sha256: String::new(),
                artifact_size_bytes: 0,
                error: format!("AppVault HTTP {}", r.status().as_u16()),
            };
        }
        Err(e) => {
            return UpdateCheckResult {
                ok: false,
                update_available: false,
                current_version: current_version.into(),
                latest_version: String::new(),
                changelog: String::new(),
                artifact_filename: String::new(),
                artifact_sha256: String::new(),
                artifact_size_bytes: 0,
                error: format!("AppVault unreachable: {e}"),
            };
        }
    };
    let Ok(body) = resp.json::<Value>().await else {
        return UpdateCheckResult {
            ok: false,
            update_available: false,
            current_version: current_version.into(),
            latest_version: String::new(),
            changelog: String::new(),
            artifact_filename: String::new(),
            artifact_sha256: String::new(),
            artifact_size_bytes: 0,
            error: "Invalid manifest JSON".into(),
        };
    };
    let Some(app_val) = body
        .get("apps")
        .and_then(|v| v.as_array())
        .and_then(|arr| arr.iter().find(|a| a.get("appName").and_then(|n| n.as_str()) == Some(app_name)))
    else {
        return UpdateCheckResult {
            ok: true,
            update_available: false,
            current_version: current_version.into(),
            latest_version: String::new(),
            changelog: String::new(),
            artifact_filename: String::new(),
            artifact_sha256: String::new(),
            artifact_size_bytes: 0,
            error: String::new(),
        };
    };
    let latest = app_val
        .get("latestVersion")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let release = app_val
        .get("releases")
        .and_then(|v| v.as_array())
        .and_then(|arr| arr.iter().find(|r| r.get("version").and_then(|v| v.as_str()) == Some(&latest)))
        .or_else(|| app_val.get("releases").and_then(|v| v.as_array()).and_then(|arr| arr.first()));
    let changelog = release
        .and_then(|r| r.get("changelog"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let art = release
        .and_then(|r| r.get("artifacts"))
        .and_then(|v| v.as_array())
        .and_then(|arr| pick_matching_artifact(arr, current_platform_name()));
    UpdateCheckResult {
        ok: true,
        update_available: is_newer_version(&latest, current_version),
        current_version: current_version.into(),
        latest_version: latest,
        changelog,
        artifact_filename: art.and_then(|a| a.get("filename")).and_then(|v| v.as_str()).unwrap_or("").into(),
        artifact_sha256: art.and_then(|a| a.get("sha256")).and_then(|v| v.as_str()).unwrap_or("").into(),
        artifact_size_bytes: art.and_then(|a| a.get("sizeBytes")).and_then(|v| v.as_u64()).unwrap_or(0),
        error: String::new(),
    }
}

/// Download a release artifact using a single-use 60s ticket, verify SHA-256, and save as a versioned file.
pub async fn download_verified_update(
    app_name: &str,
    version: &str,
    filename: &str,
    expected_sha256: &str,
) -> Result<String, String> {
    if filename.contains("..") || filename.contains('/') || filename.contains('\\') {
        return Err("Unsafe artifact filename rejected".into());
    }
    let cfg = load_vault_config().ok_or_else(|| "Missing ~/.app-vault/config.json".to_string())?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(120))
        .build()
        .map_err(|e| e.to_string())?;
    let ticket_path = format!("/DATA/api/v1/app/{app_name}/released/{version}/ticket");
    let ticket_url = format!("{}{}", cfg.server_url.trim_end_matches('/'), ticket_path);
    let mut req = client.post(ticket_url).json(&json!({ "filename": filename }));
    for (k, v) in build_signed_headers(&cfg.app_id, &cfg.app_secret, "POST", &ticket_path) {
        req = req.header(k, v);
    }
    let t_resp = req.send().await.map_err(|e| format!("Ticket request failed: {e}"))?;
    if !t_resp.status().is_success() {
        return Err(format!("Ticket HTTP {}", t_resp.status().as_u16()));
    }
    let t_json: Value = t_resp.json().await.map_err(|e| e.to_string())?;
    let dl_path = t_json
        .get("downloadPath")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "Missing downloadPath in ticket".to_string())?;
    let dl_url = format!("{}{}", cfg.server_url.trim_end_matches('/'), dl_path);

    let bytes = client
        .get(dl_url)
        .send()
        .await
        .map_err(|e| format!("Download failed: {e}"))?
        .error_for_status()
        .map_err(|e| format!("Download status error: {e}"))?
        .bytes()
        .await
        .map_err(|e| e.to_string())?;

    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    let digest = hasher.finalize();
    let mut actual_hex = String::with_capacity(64);
    for b in digest {
        actual_hex.push_str(&format!("{b:02x}"));
    }
    if !expected_sha256.trim().is_empty() && !actual_hex.eq_ignore_ascii_case(expected_sha256.trim()) {
        return Err(format!(
            "SHA-256 mismatch (expected={}, actual={actual_hex})",
            expected_sha256.trim()
        ));
    }

    let updates_dir: PathBuf = app_root().join("updates");
    fs::create_dir_all(&updates_dir).map_err(|e| e.to_string())?;
    let dest = updates_dir.join(Path::new(filename));
    let tmp = updates_dir.join(format!("{filename}.{}.tmp", Uuid::new_v4().simple()));
    fs::write(&tmp, &bytes).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        e.to_string()
    })?;
    fs::rename(&tmp, &dest).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        e.to_string()
    })?;
    Ok(dest.to_string_lossy().replace('\\', "/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_sha256_matches_rfc4231_vector() {
        let key = vec![0x0bu8; 20];
        let digest = hmac_sha256_hex(&key, b"Hi There");
        assert_eq!(digest, "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7");
    }

    #[test]
    fn semver_comparison_handles_multi_digit() {
        assert!(is_newer_version("3.5.1", "3.5.0"));
        assert!(is_newer_version("v3.10.0", "3.5.9"));
        assert!(!is_newer_version("3.5.0", "3.5.0"));
        assert!(!is_newer_version("3.4.9", "3.5.0"));
    }
}
