//! Live sync with KITSU DOCKER `~/.kitsu_docker/shared_theme.json`.
use notify::{EventKind, RecursiveMode, Watcher};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use tauri::{AppHandle, Emitter};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SharedThemePayload {
    pub theme_id: String,
    pub style_mode: String,
    pub tokens: HashMap<String, String>,
}

pub fn default_theme_tokens() -> HashMap<String, String> {
    [
        ("bg_canvas", "#18191D"),
        ("bg_panel", "#202227"),
        ("bg_card", "#23262D"),
        ("bg_input", "#111216"),
        ("bg_input_focus", "#0C0D11"),
        ("bg_button", "#262930"),
        ("bg_button_hover", "#2F333D"),
        ("bg_button_active", "#2D313A"),
        ("border", "#2E3138"),
        ("border_strong", "#3B404C"),
        ("accent_primary", "#F3C669"),
        ("accent_fg", "#18191D"),
        ("accent_selection", "#0A84FF"),
        ("accent_secondary", "#49C5B6"),
        ("text_primary", "#F0F1F4"),
        ("text_secondary", "#9BA1AE"),
        ("text_muted", "#6A707E"),
        ("success", "#4ADE80"),
        ("warning", "#F3C669"),
        ("danger", "#FB7185"),
    ]
    .into_iter()
    .map(|(k, v)| (k.into(), v.into()))
    .collect()
}

pub fn shared_theme_path() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".kitsu_docker")
        .join("shared_theme.json")
}

pub fn read_shared_theme() -> SharedThemePayload {
    let path = shared_theme_path();
    let mut tokens = default_theme_tokens();
    let mut theme_id = "score_studio".to_string();
    let mut style_mode = "studio".to_string();

    if let Ok(raw) = fs::read_to_string(&path) {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
            if let Some(id) = val
                .get("preset")
                .or_else(|| val.get("theme_id"))
                .and_then(|v| v.as_str())
            {
                theme_id = id.to_string();
            }
            if let Some(sm) = val.get("style_mode").and_then(|v| v.as_str()) {
                style_mode = sm.to_string();
            }
            if let Some(obj) = val.get("tokens").and_then(|v| v.as_object()) {
                for (k, v) in obj {
                    if let Some(s) = v.as_str() {
                        if s.starts_with('#') && s.len() == 7 {
                            tokens.insert(k.clone(), s.to_string());
                        }
                    }
                }
            }
        }
    }
    SharedThemePayload {
        theme_id,
        style_mode,
        tokens,
    }
}

pub fn start_theme_watcher(app: AppHandle) {
    let path = shared_theme_path();
    let watch_dir = path
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."));

    tauri::async_runtime::spawn(async move {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<()>();
        let _watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            if let Ok(ev) = res {
                match ev.kind {
                    EventKind::Modify(_) | EventKind::Create(_) => {
                        let _ = tx.send(());
                    }
                    _ => {}
                }
            }
        })
        .and_then(|mut w| {
            if watch_dir.exists() {
                w.watch(&watch_dir, RecursiveMode::NonRecursive)?;
            }
            Ok(w)
        });

        while rx.recv().await.is_some() {
            tokio::time::sleep(std::time::Duration::from_millis(80)).await;
            while rx.try_recv().is_ok() {}
            let payload = read_shared_theme();
            let _ = app.emit("theme-updated", payload);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_theme_has_required_tokens() {
        let t = default_theme_tokens();
        assert_eq!(t.get("accent_primary").map(String::as_str), Some("#F3C669"));
        assert_eq!(t.get("bg_canvas").map(String::as_str), Some("#18191D"));
        assert!(t.len() >= 20);
    }
}
