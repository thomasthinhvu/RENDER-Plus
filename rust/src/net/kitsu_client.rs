//! KITSU DOCKER SSO integration, `*prep*`/`*comp*` auto-update, duplicate comment guard & Data Kitsu Tools Publish.
use crate::core::models::Settings;
use regex::Regex;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct KitsuSessionInfo {
    pub authenticated: bool,
    pub api_url: String,
    pub token: String,
    pub user_name: String,
    pub active_project_id: String,
    pub active_project_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeptRuleMatch {
    pub task_type: String,
    pub status: String,
}

pub fn normalize_api_url(host: &str) -> String {
    let mut u = host.trim().trim_end_matches('/').to_string();
    if u.is_empty() {
        return u;
    }
    if !u.starts_with("http://") && !u.starts_with("https://") {
        u = format!("https://{u}");
    }
    if !u.ends_with("/api") {
        u = format!("{u}/api");
    }
    u
}

/// 3-tier KITSU DOCKER SSO probe: env vars -> `http://127.0.0.1:47900/api/kitsu/session` -> `~/.kitsu_docker/kitsu_session.json`.
pub async fn probe_sso_session() -> Option<KitsuSessionInfo> {
    let env_url = env::var("KITSU_GATEWAY_URL")
        .or_else(|_| env::var("KITSU_URL"))
        .unwrap_or_default();
    let env_tok = env::var("KITSU_ACCESS_TOKEN").unwrap_or_default();
    if !env_url.trim().is_empty() && !env_tok.trim().is_empty() {
        return Some(KitsuSessionInfo {
            authenticated: true,
            api_url: normalize_api_url(&env_url),
            token: env_tok,
            user_name: env::var("KITSU_USER_NAME").unwrap_or_else(|_| "Kitsu User".into()),
            active_project_id: env::var("KITSU_ACTIVE_PROJECT_ID").unwrap_or_default(),
            active_project_name: env::var("KITSU_ACTIVE_PROJECT_NAME").unwrap_or_default(),
        });
    }

    let session_url = env::var("KITSU_DOCKER_SESSION_URL")
        .unwrap_or_else(|_| "http://127.0.0.1:47900/api/kitsu/session".into());
    if let Ok(client) = Client::builder().no_proxy().timeout(Duration::from_millis(250)).build() {
        if let Ok(resp) = client.get(&session_url).send().await {
            if resp.status().is_success() {
                if let Ok(val) = resp.json::<Value>().await {
                    if val.get("authenticated").and_then(|v| v.as_bool()) == Some(true) {
                        let api = val
                            .get("gateway_api_url")
                            .or_else(|| val.get("kitsu_url"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        let tok = val.get("access_token").and_then(|v| v.as_str()).unwrap_or("");
                        if !api.is_empty() && !tok.is_empty() {
                            return Some(KitsuSessionInfo {
                                authenticated: true,
                                api_url: normalize_api_url(api),
                                token: tok.into(),
                                user_name: val.get("user_name").and_then(|v| v.as_str()).unwrap_or("Kitsu User").into(),
                                active_project_id: val.get("active_project_id").and_then(|v| v.as_str()).unwrap_or("").into(),
                                active_project_name: val.get("active_project_name").and_then(|v| v.as_str()).unwrap_or("").into(),
                            });
                        }
                    }
                }
            }
        }
    }

    let sfile: PathBuf = dirs::home_dir()?.join(".kitsu_docker").join("kitsu_session.json");
    let raw = fs::read_to_string(sfile).ok()?;
    let val: Value = serde_json::from_str(&raw).ok()?;
    let api = val.get("gateway_api_url").or_else(|| val.get("kitsu_url")).and_then(|v| v.as_str()).unwrap_or("");
    let tok = val.get("access_token").and_then(|v| v.as_str()).unwrap_or("");
    if api.is_empty() || tok.is_empty() {
        return None;
    }
    Some(KitsuSessionInfo {
        authenticated: true,
        api_url: normalize_api_url(api),
        token: tok.into(),
        user_name: val.get("user_name").and_then(|v| v.as_str()).unwrap_or("Kitsu User").into(),
        active_project_id: val.get("active_project_id").and_then(|v| v.as_str()).unwrap_or("").into(),
        active_project_name: val.get("active_project_name").and_then(|v| v.as_str()).unwrap_or("").into(),
    })
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct StoredKitsuAuth {
    pub api_url: String,
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: String,
    #[serde(default)]
    pub user_name: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub password_b64: String,
    #[serde(default)]
    pub active_project_id: String,
    #[serde(default)]
    pub active_project_name: String,
}

pub fn load_stored_kitsu_auth() -> Option<StoredKitsuAuth> {
    let raw = fs::read_to_string(crate::core::paths::kitsu_auth_file()).ok()?;
    let auth: StoredKitsuAuth = serde_json::from_str(&raw).ok()?;
    if auth.api_url.trim().is_empty() || auth.access_token.trim().is_empty() {
        return None;
    }
    Some(auth)
}

pub fn save_stored_kitsu_auth(auth: &StoredKitsuAuth) {
    if let Ok(txt) = serde_json::to_string_pretty(auth) {
        let _ = crate::core::paths::atomic_write_string(&crate::core::paths::kitsu_auth_file(), &txt);
    }
}

pub fn clear_stored_kitsu_auth() {
    let _ = fs::remove_file(crate::core::paths::kitsu_auth_file());
}

/// Restore Kitsu session from KITSU DOCKER SSO first, then from persistent `settings/kitsu_auth.json`.
/// Automatically refreshes expired JWT via `/auth/refresh-token` or re-logins via saved credentials.
pub async fn restore_or_refresh_kitsu_session() -> Option<KitsuSessionInfo> {
    if let Some(sso) = probe_sso_session().await {
        return Some(sso);
    }
    let mut auth = load_stored_kitsu_auth()?;
    let api = normalize_api_url(&auth.api_url);
    auth.api_url = api.clone();

    if let Ok(client) = Client::builder().timeout(Duration::from_secs(6)).build() {
        let check = client
            .get(format!("{api}/auth/authenticated"))
            .bearer_auth(&auth.access_token)
            .send()
            .await;

        let valid = matches!(&check, Ok(r) if r.status().is_success());
        if !valid {
            let mut refreshed = false;
            if !auth.refresh_token.is_empty() {
                if let Ok(r) = client
                    .post(format!("{api}/auth/refresh-token"))
                    .bearer_auth(&auth.refresh_token)
                    .send()
                    .await
                {
                    if r.status().is_success() {
                        if let Ok(val) = r.json::<Value>().await {
                            if let Some(tok) = val.get("access_token").and_then(|v| v.as_str()) {
                                if !tok.is_empty() {
                                    auth.access_token = tok.to_string();
                                    if let Some(rt) = val.get("refresh_token").and_then(|v| v.as_str()) {
                                        if !rt.is_empty() {
                                            auth.refresh_token = rt.to_string();
                                        }
                                    }
                                    save_stored_kitsu_auth(&auth);
                                    refreshed = true;
                                }
                            }
                        }
                    }
                }
            }
            if !refreshed && !auth.email.is_empty() && !auth.password_b64.is_empty() {
                use base64::Engine;
                if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(&auth.password_b64) {
                    if let Ok(pw) = String::from_utf8(bytes) {
                        if let Ok(r) = client
                            .post(format!("{api}/auth/login"))
                            .json(&serde_json::json!({ "email": auth.email, "password": pw }))
                            .send()
                            .await
                        {
                            if r.status().is_success() {
                                if let Ok(val) = r.json::<Value>().await {
                                    if let Some(tok) = val.get("access_token").and_then(|v| v.as_str()) {
                                        if !tok.is_empty() {
                                            auth.access_token = tok.to_string();
                                            if let Some(rt) = val.get("refresh_token").and_then(|v| v.as_str()) {
                                                if !rt.is_empty() {
                                                    auth.refresh_token = rt.to_string();
                                                }
                                            }
                                            save_stored_kitsu_auth(&auth);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    Some(KitsuSessionInfo {
        authenticated: true,
        api_url: auth.api_url,
        token: auth.access_token,
        user_name: if auth.user_name.is_empty() { auth.email } else { auth.user_name },
        active_project_id: auth.active_project_id,
        active_project_name: auth.active_project_name,
    })
}

/// Match `*prep*` -> Prepare / WIP (ĐagLàm💪) or `*comp*` -> Compositing / WIP (ĐagLàm💪).
pub fn detect_department_rule(shot_or_script: &str, prep_task: &str, comp_task: &str, wip_status: &str) -> Option<DeptRuleMatch> {
    let low = shot_or_script.to_ascii_lowercase();
    if low.contains("prep") {
        return Some(DeptRuleMatch {
            task_type: prep_task.to_string(),
            status: wip_status.to_string(),
        });
    }
    if low.contains("comp") {
        return Some(DeptRuleMatch {
            task_type: comp_task.to_string(),
            status: wip_status.to_string(),
        });
    }
    None
}

/// True if an existing comment already contains the same output path (slash/case insensitive).
pub fn has_duplicate_comment(existing_comments: &[String], new_path: &str) -> bool {
    let norm = |s: &str| s.trim().replace('\\', "/").trim_end_matches('/').to_ascii_lowercase();
    let target = norm(new_path);
    !target.is_empty() && existing_comments.iter().any(|c| norm(c).contains(&target))
}

static POSTED_CACHE: OnceLock<Mutex<HashSet<(String, String)>>> = OnceLock::new();

fn posted_cache() -> &'static Mutex<HashSet<(String, String)>> {
    POSTED_CACHE.get_or_init(|| Mutex::new(HashSet::new()))
}

fn norm_comment_key(s: &str) -> String {
    s.trim().replace('\\', "/").trim_end_matches('/').to_ascii_lowercase()
}

/// Extract shot name + output folder from output pattern or `.nk` script path.
pub fn extract_shot_name(output_path: &str, script_path: &str) -> String {
    let fname = Path::new(script_path)
        .file_stem()
        .or_else(|| Path::new(output_path).file_stem())
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .trim();
    if fname.is_empty() {
        return String::new();
    }
    // Strip trailing _Artist-comp_v01 / _comp_v02 / _v03
    if let Ok(re) = Regex::new(r"(?i)^(.+?)_(?:[a-z0-9]+-)?(?:comp|prep|roto|paint|light|fx|anim)(?:_v\d+.*)?$") {
        if let Some(c) = re.captures(fname) {
            if let Some(m) = c.get(1) {
                return m.as_str().to_string();
            }
        }
    }
    if let Ok(re) = Regex::new(r"(?i)^(.+?)_v\d+.*$") {
        if let Some(c) = re.captures(fname) {
            if let Some(m) = c.get(1) {
                return m.as_str().to_string();
            }
        }
    }
    fname.to_string()
}

/// Match a Kitsu task status object by exact name, short_name, or substring.
pub fn match_kitsu_status<'a>(statuses: &'a [Value], target: &str) -> Option<&'a Value> {
    let t_low = target.trim().to_ascii_lowercase();
    if t_low.is_empty() {
        return None;
    }
    for s in statuses {
        let name = s.get("name").and_then(|v| v.as_str()).unwrap_or("").trim().to_ascii_lowercase();
        let short = s.get("short_name").and_then(|v| v.as_str()).unwrap_or("").trim().to_ascii_lowercase();
        if name == t_low || short == t_low {
            return Some(s);
        }
    }
    // Fallback: match core prefix before parentheses (e.g. "WIP" from "WIP (ĐagLàm💪)")
    let core = t_low.split('(').next().unwrap_or(&t_low).trim();
    for s in statuses {
        let name = s.get("name").and_then(|v| v.as_str()).unwrap_or("").trim().to_ascii_lowercase();
        let short = s.get("short_name").and_then(|v| v.as_str()).unwrap_or("").trim().to_ascii_lowercase();
        if (!core.is_empty() && (name.contains(core) || short.contains(core))) || name.contains(&t_low) {
            return Some(s);
        }
    }
    None
}

async fn kitsu_get_json(client: &Client, url: &str, token: &str) -> Result<Value, String> {
    let resp = client
        .get(url)
        .bearer_auth(token)
        .send()
        .await
        .map_err(|e| format!("GET {url} failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("GET {url} HTTP {}", resp.status()));
    }
    resp.json::<Value>().await.map_err(|e| format!("JSON decode failed: {e}"))
}

async fn kitsu_get_task_types(client: &Client, api_url: &str, project_id: &str, token: &str) -> Result<Value, String> {
    if let Ok(v) = kitsu_get_json(client, &format!("{api_url}/data/projects/{project_id}/task-types"), token).await {
        if v.as_array().map(|a| !a.is_empty()).unwrap_or(false) {
            return Ok(v);
        }
    }
    kitsu_get_json(client, &format!("{api_url}/data/task-types"), token).await
}

async fn kitsu_get_task_statuses(client: &Client, api_url: &str, project_id: &str, token: &str) -> Result<Value, String> {
    if let Ok(v) = kitsu_get_json(client, &format!("{api_url}/data/projects/{project_id}/settings/task-status"), token).await {
        if v.as_array().map(|a| !a.is_empty()).unwrap_or(false) {
            return Ok(v);
        }
    }
    kitsu_get_json(client, &format!("{api_url}/data/task-status"), token).await
}

/// Fetch open Kitsu projects `(id, name)` for the connected session.
pub async fn fetch_open_projects(api_url: &str, token: &str) -> Result<Vec<(String, String)>, String> {
    let client = Client::builder().no_proxy().timeout(Duration::from_secs(10)).build().map_err(|e| e.to_string())?;
    let val = kitsu_get_json(&client, &format!("{api_url}/data/projects/open"), token).await?;
    Ok(val
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|x| {
                    Some((
                        x.get("id")?.as_str()?.to_string(),
                        x.get("name")?.as_str()?.to_string(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default())
}

/// Fetch Kitsu task statuses `(id, name)` for a project (falling back to global `/data/task-status`).
pub async fn fetch_task_statuses(api_url: &str, project_id: &str, token: &str) -> Result<Vec<(String, String)>, String> {
    let client = Client::builder().no_proxy().timeout(Duration::from_secs(10)).build().map_err(|e| e.to_string())?;
    let val = kitsu_get_task_statuses(&client, api_url, project_id, token).await?;
    Ok(val
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|x| {
                    Some((
                        x.get("id")?.as_str()?.to_string(),
                        x.get("name")?.as_str()?.to_string(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default())
}

/// True when the user selected `No Change` (skip Kitsu status & comment update).
pub fn is_no_change_status(status: &str) -> bool {
    let s = status.trim().to_ascii_lowercase();
    s.is_empty() || s == "__no_change__" || s == "no change"
}

/// Automatically update Kitsu task status (`*prep*` -> Prepare, `*comp*` -> Compositing) and post output folder comment.
pub async fn auto_update_kitsu_after_render(
    session: Option<KitsuSessionInfo>,
    settings: &Settings,
    script_path: &str,
    output_path: &str,
) -> Result<String, String> {
    if !settings.kitsu_auto_update {
        return Ok("Kitsu auto-update disabled in Settings.".into());
    }
    let combined = format!("{script_path} {output_path}");
    let Some(rule) = detect_department_rule(
        &combined,
        &settings.kitsu_prep_task,
        &settings.kitsu_comp_task,
        &settings.kitsu_comp_status,
    ) else {
        return Ok("Kitsu auto-update skipped: script is neither *prep* nor *comp*.".into());
    };
    let target_status_name = if rule.task_type.eq_ignore_ascii_case(&settings.kitsu_prep_task) {
        settings.kitsu_prep_status.clone()
    } else {
        settings.kitsu_comp_status.clone()
    };
    if is_no_change_status(&target_status_name) {
        return Ok(format!(
            "Kitsu auto-update skipped: {} status set to No Change.",
            rule.task_type
        ));
    }

    let (api_url, token, project_id) = if let Some(s) = session {
        (
            s.api_url,
            s.token,
            if !s.active_project_id.is_empty() {
                s.active_project_id
            } else {
                settings.extra.get("kitsu_project_id").and_then(|v| v.as_str()).unwrap_or("").to_string()
            },
        )
    } else {
        let u = settings.extra.get("kitsu_url").and_then(|v| v.as_str()).unwrap_or("");
        let t = settings.extra.get("kitsu_token").and_then(|v| v.as_str()).unwrap_or("");
        let p = settings.extra.get("kitsu_project_id").and_then(|v| v.as_str()).unwrap_or("");
        (normalize_api_url(u), t.to_string(), p.to_string())
    };

    if api_url.is_empty() || token.is_empty() || project_id.is_empty() {
        return Err(format!(
            "Kitsu auto-update skipped ({}): configure Kitsu login/project or open KITSU DOCKER.",
            rule.task_type
        ));
    }

    let shot_name = extract_shot_name(output_path, script_path);
    if shot_name.is_empty() {
        return Err("Kitsu auto-update: could not parse shot name.".into());
    }
    let comment_path = Path::new(output_path)
        .parent()
        .map(|p| p.to_string_lossy().replace('/', "\\"))
        .unwrap_or_else(|| output_path.replace('/', "\\"));

    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(12))
        .build()
        .map_err(|e| e.to_string())?;

    let shots_val = kitsu_get_json(&client, &format!("{api_url}/data/projects/{project_id}/shots"), &token).await?;
    let shots = shots_val.as_array().ok_or("Invalid shots response")?;
    let low_target = shot_name.to_ascii_lowercase();
    let mut shot_id = shots.iter().find_map(|s| {
        let nm = s.get("name").and_then(|v| v.as_str()).unwrap_or("").trim();
        nm.eq_ignore_ascii_case(&low_target)
            .then(|| s.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string())
    });
    if shot_id.is_none() {
        shot_id = shots
            .iter()
            .filter(|s| {
                let nm = s.get("name").and_then(|v| v.as_str()).unwrap_or("").trim().to_ascii_lowercase();
                !nm.is_empty() && low_target.contains(&nm)
            })
            .max_by_key(|s| s.get("name").and_then(|v| v.as_str()).map(|x| x.len()).unwrap_or(0))
            .and_then(|s| s.get("id").and_then(|v| v.as_str()).map(str::to_string));
    }
    let shot_id = shot_id.ok_or_else(|| format!("Kitsu auto-update: shot '{shot_name}' not found in project."))?;

    let tt_val = kitsu_get_task_types(&client, &api_url, &project_id, &token).await?;
    let mut tt_by_id = HashMap::new();
    if let Some(arr) = tt_val.as_array() {
        for t in arr {
            if let (Some(id), Some(nm)) = (t.get("id").and_then(|v| v.as_str()), t.get("name").and_then(|v| v.as_str())) {
                tt_by_id.insert(id.to_string(), nm.trim().to_string());
            }
        }
    }

    let tasks_val = kitsu_get_json(&client, &format!("{api_url}/data/shots/{shot_id}/tasks"), &token).await?;
    let tasks = tasks_val.as_array().ok_or("Invalid tasks response")?;
    let target_task = tasks
        .iter()
        .find(|t| {
            let tid = t.get("task_type_id").and_then(|v| v.as_str()).unwrap_or("");
            tt_by_id.get(tid).map(|n| n.eq_ignore_ascii_case(&rule.task_type)).unwrap_or(false)
        })
        .ok_or_else(|| format!("Kitsu auto-update: task '{}' not found on shot '{shot_name}'.", rule.task_type))?;

    let statuses_val = kitsu_get_task_statuses(&client, &api_url, &project_id, &token).await?;
    let statuses = statuses_val.as_array().ok_or("Invalid statuses response")?;
    let st_obj = match_kitsu_status(statuses, &target_status_name)
        .ok_or_else(|| format!("Kitsu auto-update: status '{target_status_name}' not found in project."))?;

    let tid = target_task.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let sid = st_obj.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let current_sid = target_task.get("task_status_id").and_then(|v| v.as_str()).unwrap_or("");
    let dedup_key = (tid.clone(), norm_comment_key(&comment_path));

    if current_sid == sid {
        if let Ok(c) = posted_cache().lock() {
            if c.contains(&dedup_key) {
                return Ok(format!(
                    "Kitsu auto-update skipped: {shot_name} [{}] already commented ({comment_path})",
                    rule.task_type
                ));
            }
        }
        if let Ok(c_val) = kitsu_get_json(&client, &format!("{api_url}/data/tasks/{tid}/comments?limit=30"), &token).await {
            let texts: Vec<String> = c_val
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.get("text").and_then(|v| v.as_str()).map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            if has_duplicate_comment(&texts, &comment_path) {
                if let Ok(mut c) = posted_cache().lock() {
                    c.insert(dedup_key);
                }
                return Ok(format!(
                    "Kitsu auto-update skipped: {shot_name} [{}] already commented ({comment_path})",
                    rule.task_type
                ));
            }
        }
    }

    let post_resp = client
        .post(format!("{api_url}/actions/tasks/{tid}/comment"))
        .bearer_auth(&token)
        .json(&serde_json::json!({
            "task_status_id": sid,
            "comment": comment_path,
        }))
        .send()
        .await
        .map_err(|e| format!("Kitsu POST comment failed: {e}"))?;
    if !post_resp.status().is_success() {
        return Err(format!("Kitsu POST comment HTTP {}", post_resp.status()));
    }
    if let Ok(mut c) = posted_cache().lock() {
        c.insert(dedup_key);
    }
    let st_label = st_obj.get("name").and_then(|v| v.as_str()).unwrap_or(&target_status_name);
    Ok(format!(
        "Kitsu updated: {shot_name} [{} -> {st_label}] ({comment_path})",
        rule.task_type
    ))
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct KitsuFilterOptions {
    pub projects: Vec<(String, String)>,
    pub task_types: Vec<(String, String)>,
    pub statuses: Vec<(String, String)>,
    pub persons: Vec<(String, String)>,
}

/// Fetch projects, task types, statuses, and persons for the Batch Shots Kitsu Filter dialog.
pub async fn fetch_kitsu_filter_options(session: KitsuSessionInfo, project_id: &str) -> Result<KitsuFilterOptions, String> {
    let client = Client::builder().timeout(Duration::from_secs(10)).build().map_err(|e| e.to_string())?;
    let api = &session.api_url;
    let tok = &session.token;

    let proj_v = kitsu_get_json(&client, &format!("{api}/data/projects/open"), tok).await.unwrap_or(Value::Array(vec![]));
    let projects: Vec<(String, String)> = proj_v
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| Some((x.get("id")?.as_str()?.to_string(), x.get("name")?.as_str()?.to_string())))
                .collect()
        })
        .unwrap_or_default();

    let pid = if !project_id.is_empty() {
        project_id.to_string()
    } else if !session.active_project_id.is_empty() {
        session.active_project_id.clone()
    } else {
        projects.first().map(|p| p.0.clone()).unwrap_or_default()
    };

    let mut out = KitsuFilterOptions { projects, ..Default::default() };
    if pid.is_empty() {
        return Ok(out);
    }

    let tt_v = kitsu_get_task_types(&client, api, &pid, tok).await.unwrap_or(Value::Array(vec![]));
    out.task_types = tt_v
        .as_array()
        .map(|a| a.iter().filter_map(|x| Some((x.get("id")?.as_str()?.to_string(), x.get("name")?.as_str()?.to_string()))).collect())
        .unwrap_or_default();

    let st_v = kitsu_get_task_statuses(&client, api, &pid, tok).await.unwrap_or(Value::Array(vec![]));
    out.statuses = st_v
        .as_array()
        .map(|a| a.iter().filter_map(|x| Some((x.get("id")?.as_str()?.to_string(), x.get("name")?.as_str()?.to_string()))).collect())
        .unwrap_or_default();

    let per_v = kitsu_get_json(&client, &format!("{api}/data/persons"), tok).await.unwrap_or(Value::Array(vec![]));
    out.persons = per_v
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| {
                    let id = x.get("id")?.as_str()?.to_string();
                    let full = x.get("full_name").or_else(|| x.get("first_name")).and_then(|v| v.as_str()).unwrap_or("User").to_string();
                    Some((id, full))
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(out)
}

/// Return Kitsu shot names matching `(task_type_id, status_ids, person_id)`.
pub async fn query_kitsu_shot_names(
    session: KitsuSessionInfo,
    project_id: &str,
    task_type_id: &str,
    status_ids: &[String],
    person_id: &str,
) -> Result<Vec<String>, String> {
    let client = Client::builder().timeout(Duration::from_secs(12)).build().map_err(|e| e.to_string())?;
    let api = &session.api_url;
    let tok = &session.token;
    let shots_v = kitsu_get_json(&client, &format!("{api}/data/projects/{project_id}/shots"), tok).await?;
    let tasks_v = kitsu_get_json(&client, &format!("{api}/data/projects/{project_id}/tasks"), tok).await?;

    let mut shot_map = HashMap::new();
    if let Some(arr) = shots_v.as_array() {
        for s in arr {
            if let (Some(id), Some(nm)) = (s.get("id").and_then(|v| v.as_str()), s.get("name").and_then(|v| v.as_str())) {
                shot_map.insert(id.to_string(), nm.trim().to_string());
            }
        }
    }
    let mut matched = HashSet::new();
    if let Some(arr) = tasks_v.as_array() {
        for t in arr {
            if !task_type_id.is_empty() && t.get("task_type_id").and_then(|v| v.as_str()).unwrap_or("") != task_type_id {
                continue;
            }
            if !status_ids.is_empty() {
                let st = t.get("task_status_id").and_then(|v| v.as_str()).unwrap_or("");
                if !status_ids.iter().any(|x| x == st) {
                    continue;
                }
            }
            if !person_id.is_empty() {
                let assignees = t.get("assignees").and_then(|v| v.as_array());
                let has_p = assignees
                    .map(|a| a.iter().any(|x| x.as_str() == Some(person_id)))
                    .unwrap_or(false);
                if !has_p {
                    continue;
                }
            }
            let eid = t.get("entity_id").or_else(|| t.get("shot_id")).and_then(|v| v.as_str()).unwrap_or("");
            if let Some(sn) = shot_map.get(eid) {
                matched.insert(sn.clone());
            }
        }
    }
    let mut out: Vec<String> = matched.into_iter().collect();
    out.sort();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_prep_and_comp_rules() {
        let p = detect_department_rule("DEMO_SC01_0010_Tom-prep_v02.nk", "Prepare", "Compositing", "WIP (ĐagLàm💪)").unwrap();
        assert_eq!(p.task_type, "Prepare");
        let c = detect_department_rule("DEMO_SC01_0010_Tom-comp_v02.nk", "Prepare", "Compositing", "WIP (ĐagLàm💪)").unwrap();
        assert_eq!(c.task_type, "Compositing");
        assert!(detect_department_rule("DEMO_SC01_0010_anim_v02.nk", "Prepare", "Compositing", "WIP").is_none());
    }

    #[test]
    fn prevents_duplicate_comment_for_same_version_allows_bump() {
        let existing = vec![r"E:\renders\shot_comp_v01".to_string()];
        assert!(has_duplicate_comment(&existing, "E:/renders/shot_comp_v01/"));
        assert!(!has_duplicate_comment(&existing, "E:/renders/shot_comp_v02"));
    }

    #[test]
    fn extracts_shot_name_from_script() {
        assert_eq!(extract_shot_name("", "Y:/shots/DEMO_SC01_0010_Tom-comp_v03.nk"), "DEMO_SC01_0010");
        assert_eq!(extract_shot_name("", "DEMO_SC02_0020_prep_v01.nk"), "DEMO_SC02_0020");
    }

    #[test]
    fn matches_kitsu_status_emoji_and_prefix() {
        let arr = vec![
            serde_json::json!({"id": "1", "name": "Todo", "short_name": "TODO"}),
            serde_json::json!({"id": "2", "name": "WIP (ĐagLàm💪)", "short_name": "WIP"}),
        ];
        assert_eq!(match_kitsu_status(&arr, "WIP (ĐagLàm💪)").unwrap()["id"], "2");
        assert_eq!(match_kitsu_status(&arr, "WIP").unwrap()["id"], "2");
        assert!(is_no_change_status("__no_change__"));
        assert!(is_no_change_status("No Change"));
        assert!(!is_no_change_status("WIP (ĐagLàm💪)"));
    }
}
