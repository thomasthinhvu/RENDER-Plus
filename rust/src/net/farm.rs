//! Farm 3.0 LAN Auto-Discovery (UDP `:8791`), Weighted Chunking, Built-in Slave (`:8792`),
//! Idle-Only Workstation Mode, 1-Click Install Slave Service & Mobile Web Monitor (`:8788`).
use crate::core::paths::{app_root, atomic_write_string, settings_dir};
use crate::core::process::silent;
use crate::engine::scheduler::RenderManager;
use serde::{Deserialize, Serialize};
use std::fs;
use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FarmNodeInfo {
    pub name: String,
    pub os: String,
    pub ip: String,
    pub port: u16,
    pub cpus: usize,
    pub ram_gb: f64,
    pub nuke_version: String,
    pub state: String,
    pub enabled: bool,
    #[serde(default)]
    pub cpu_pct: f32,
    #[serde(default)]
    pub ram_pct: f32,
    #[serde(default)]
    pub weight: u32,
    #[serde(default)]
    pub idle_only: bool,
}

/// Compute node performance weight for Weighted Dynamic Chunking (strong workstations get larger chunks).
pub fn compute_node_weight(cpus: usize, ram_gb: f64) -> u32 {
    let cpu_score = (cpus as u32).clamp(2, 128) / 4;
    let ram_score = (ram_gb as u32).clamp(8, 512) / 16;
    (cpu_score + ram_score).clamp(1, 16)
}

/// Scale `base_chunk` proportionally to node weight so fast and slow machines finish together.
pub fn weighted_chunk_size(base_chunk: usize, node: &FarmNodeInfo) -> usize {
    let w = if node.weight > 0 {
        node.weight
    } else {
        compute_node_weight(node.cpus, node.ram_gb)
    };
    ((base_chunk.max(1) as f64) * (w as f64 / 4.0).clamp(0.5, 2.5)).round().max(1.0) as usize
}

/// Collect local workstation node metadata for Farm 3.0.
pub fn collect_node_profile(port: u16) -> FarmNodeInfo {
    let mut sys = sysinfo::System::new_all();
    sys.refresh_cpu_all();
    sys.refresh_memory();
    let cpus = sys.cpus().len().max(1);
    let ram_gb = (sys.total_memory() as f64 / (1024.0 * 1024.0 * 1024.0)).round();
    let cpu_pct = if cpus > 0 {
        sys.cpus().iter().map(|c| c.cpu_usage()).sum::<f32>() / cpus as f32
    } else {
        0.0
    };
    let ram_pct = if sys.total_memory() > 0 {
        (sys.used_memory() as f64 / sys.total_memory() as f64 * 100.0) as f32
    } else {
        0.0
    };
    FarmNodeInfo {
        name: sysinfo::System::host_name().unwrap_or_else(|| "Workstation".into()),
        os: std::env::consts::OS.to_string(),
        ip: "127.0.0.1".into(),
        port,
        cpus,
        ram_gb,
        nuke_version: String::new(),
        state: "idle".into(),
        enabled: true,
        cpu_pct,
        ram_pct,
        weight: compute_node_weight(cpus, ram_gb),
        idle_only: false,
    }
}

/// Broadcast UDP `:8791` discovery probe on LAN and collect responding Slaves / RENDER+ nodes.
pub fn scan_lan_udp(timeout_ms: u64) -> Vec<FarmNodeInfo> {
    let mut found = Vec::new();
    let Ok(sock) = UdpSocket::bind("0.0.0.0:0") else {
        return found;
    };
    let _ = sock.set_broadcast(true);
    let _ = sock.set_read_timeout(Some(Duration::from_millis(timeout_ms.max(150))));
    let _ = sock.send_to(b"TRENDER_DISCOVER", "255.255.255.255:8791");

    let mut buf = [0u8; 4096];
    while let Ok((n, addr)) = sock.recv_from(&mut buf) {
        if let Ok(mut node) = serde_json::from_slice::<FarmNodeInfo>(&buf[..n]) {
            node.ip = addr.ip().to_string();
            found.push(node);
        }
    }
    found
}

/// Start UDP `:8791` beacon responder when Built-in Slave is enabled.
pub fn spawn_slave_beacon_and_server(slave_port: u16, active: Arc<AtomicBool>, idle_only: Arc<AtomicBool>) {
    // 1. UDP :8791 responder
    let act_udp = Arc::clone(&active);
    let idle_udp = Arc::clone(&idle_only);
    std::thread::spawn(move || {
        let Ok(sock) = UdpSocket::bind("0.0.0.0:8791") else {
            return;
        };
        let _ = sock.set_read_timeout(Some(Duration::from_millis(500)));
        let mut buf = [0u8; 256];
        loop {
            if !act_udp.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(400));
                continue;
            }
            if let Ok((n, addr)) = sock.recv_from(&mut buf) {
                if &buf[..n] == b"TRENDER_DISCOVER" {
                    let mut prof = collect_node_profile(slave_port);
                    prof.idle_only = idle_udp.load(Ordering::Relaxed);
                    prof.state = if prof.idle_only && prof.cpu_pct > 55.0 {
                        "busy (workstation)".into()
                    } else {
                        "idle".into()
                    };
                    if let Ok(json) = serde_json::to_vec(&prof) {
                        let _ = sock.send_to(&json, addr);
                    }
                }
            }
        }
    });

    // 2. Slave HTTP profile & status endpoint on :slave_port
    tauri::async_runtime::spawn(async move {
        let Ok(listener) = TcpListener::bind(format!("0.0.0.0:{slave_port}")).await else {
            return;
        };
        let sem = Arc::new(tokio::sync::Semaphore::new(16));
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                continue;
            };
            let Ok(permit) = Arc::clone(&sem).try_acquire_owned() else {
                continue;
            };
            let act_c = Arc::clone(&active);
            let idle_c = Arc::clone(&idle_only);
            tokio::spawn(async move {
                let _permit = permit;
                let mut reader = BufReader::new(&mut stream);
                let mut req_line = String::new();
                if tokio::time::timeout(Duration::from_secs(3), reader.read_line(&mut req_line))
                    .await
                    .is_err()
                {
                    return;
                }
                let mut prof = tokio::task::spawn_blocking(move || collect_node_profile(slave_port))
                    .await
                    .unwrap_or_else(|_| FarmNodeInfo {
                        name: "Workstation".into(),
                        os: std::env::consts::OS.to_string(),
                        ip: "127.0.0.1".into(),
                        port: slave_port,
                        cpus: 1,
                        ram_gb: 0.0,
                        nuke_version: String::new(),
                        state: "idle".into(),
                        enabled: false,
                        cpu_pct: 0.0,
                        ram_pct: 0.0,
                        weight: 1,
                        idle_only: false,
                    });
                prof.enabled = act_c.load(Ordering::Relaxed);
                prof.idle_only = idle_c.load(Ordering::Relaxed);
                let body = serde_json::to_string(&prof).unwrap_or_else(|_| "{}".into());
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = tokio::time::timeout(Duration::from_secs(3), stream.write_all(resp.as_bytes())).await;
            });
        }
    });
}

/// Install a native silent auto-start Slave Service for Windows / macOS / Linux.
pub fn install_slave_service() -> Result<String, String> {
    let farm_dir = settings_dir().join("farm");
    let _ = fs::create_dir_all(&farm_dir);
    let root = app_root();
    let slave_py = root.join("trender_slave.py");
    #[cfg(windows)]
    {
        let bat = farm_dir.join("RENDER+_Slave_Service.bat");
        let exe = std::env::current_exe().unwrap_or_else(|_| root.join("RenderPlus.exe"));
        let cmd_body = if slave_py.is_file() {
            format!("@echo off\r\nstart /b \"\" pythonw \"{}\" --daemon\r\n", slave_py.display())
        } else {
            format!("@echo off\r\nstart /b \"\" \"{}\" --slave\r\n", exe.display())
        };
        atomic_write_string(&bat, &cmd_body).map_err(|e| e.to_string())?;
        let _ = silent("schtasks")
            .args([
                "/Create",
                "/TN",
                "RENDERPlus_Slave",
                "/TR",
                &format!("\"{}\"", bat.display()),
                "/SC",
                "ONLOGON",
                "/RL",
                "LIMITED",
                "/F",
            ])
            .status();
        Ok(format!("Installed Slave auto-start task 'RENDERPlus_Slave' ({})", bat.display()))
    }
    #[cfg(target_os = "macos")]
    {
        let home = dirs::home_dir().ok_or("No home directory")?;
        let plist = home.join("Library/LaunchAgents/com.renderplus.slave.plist");
        let body = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict><key>Label</key><string>com.renderplus.slave</string><key>ProgramArguments</key><array><string>/usr/bin/python3</string><string>{}</string></array><key>RunAtLoad</key><true/></dict></plist>\n",
            slave_py.display()
        );
        atomic_write_string(&plist, &body).map_err(|e| e.to_string())?;
        Ok(format!("Installed macOS LaunchAgent: {}", plist.display()))
    }
    #[cfg(target_os = "linux")]
    {
        let home = dirs::home_dir().ok_or("No home directory")?;
        let svc = home.join(".config/systemd/user/renderplus-slave.service");
        let body = format!(
            "[Unit]\nDescription=RENDER+ Farm Slave\n[Service]\nExecStart=/usr/bin/python3 {}\nRestart=always\n[Install]\nWantedBy=default.target\n",
            slave_py.display()
        );
        atomic_write_string(&svc, &body).map_err(|e| e.to_string())?;
        Ok(format!("Installed Linux systemd user service: {}", svc.display()))
    }
}

/// Start lightweight Mobile Web Monitor HTTP server (`:8788`) for LAN phone monitoring.
pub fn spawn_mobile_web_monitor(port: u16, mgr: Arc<RenderManager>, enabled: Arc<AtomicBool>) {
    tauri::async_runtime::spawn(async move {
        let Ok(listener) = TcpListener::bind(format!("0.0.0.0:{port}")).await else {
            return;
        };
        let sem = Arc::new(tokio::sync::Semaphore::new(16));
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                continue;
            };
            let Ok(permit) = Arc::clone(&sem).try_acquire_owned() else {
                continue;
            };
            let mgr_c = Arc::clone(&mgr);
            let en_c = Arc::clone(&enabled);
            tokio::spawn(async move {
                let _permit = permit;
                let mut reader = BufReader::new(&mut stream);
                let mut req_line = String::new();
                if tokio::time::timeout(Duration::from_secs(3), reader.read_line(&mut req_line))
                    .await
                    .is_err()
                {
                    return;
                }
                if !en_c.load(Ordering::Relaxed) {
                    let msg = "Mobile Web Monitor is disabled in RENDER+ Settings.";
                    let r = format!("HTTP/1.1 503 Service Unavailable\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", msg.len(), msg);
                    let _ = tokio::time::timeout(Duration::from_secs(3), stream.write_all(r.as_bytes())).await;
                    return;
                }
                let (ctype, body) = if req_line.starts_with("GET /api/status") {
                    let jobs_json: Vec<serde_json::Value> = mgr_c
                        .jobs
                        .lock()
                        .map(|list| {
                            list.iter()
                                .map(|j| {
                                    serde_json::json!({
                                        "id": j.id,
                                        "name": j.name,
                                        "state": j.state,
                                        "frames_done": j.frames_done,
                                        "frames_total": j.frames_total,
                                        "error": j.error,
                                    })
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    ("application/json", serde_json::to_string(&jobs_json).unwrap_or_else(|_| "[]".into()))
                } else {
                    let html = r#"<!DOCTYPE html><html><head><meta name="viewport" content="width=device-width,initial-scale=1"><title>RENDER+ Mobile Monitor</title><style>body{background:#121318;color:#e5e7eb;font-family:system-ui;padding:12px}h2{color:#e6a32e;margin:0 0 10px}.card{background:#1a1c23;border:1px solid #2b2f3a;border-radius:8px;padding:10px;margin-bottom:8px}.bar{height:8px;background:#262932;border-radius:4px;overflow:hidden;margin-top:6px}.fill{height:100%;background:#4ade80}</style></head><body><h2>RENDER+ LAN Monitor</h2><div id="list">Loading…</div><script>async function tick(){const r=await fetch('/api/status');const jobs=await r.json();document.getElementById('list').innerHTML=jobs.map(j=>{const p=j.frames_total?Math.round(j.frames_done*100/j.frames_total):0;return `<div class="card"><b>${j.name}</b> — ${j.state} (${j.frames_done}/${j.frames_total} · ${p}%)<div class="bar"><div class="fill" style="width:${p}%"></div></div></div>`}).join('')||'No jobs in queue.'}tick();setInterval(tick,2000);</script></body></html>"#;
                    ("text/html; charset=utf-8", html.to_string())
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = tokio::time::timeout(Duration::from_secs(3), stream.write_all(resp.as_bytes())).await;
            });
        }
    });
}

/// Send a notification message to Telegram Bot and/or Discord Webhook asynchronously.
pub async fn send_notification(telegram_token: &str, telegram_chat: &str, discord_url: &str, text: &str) {
    let Ok(client) = reqwest::Client::builder().timeout(Duration::from_secs(6)).build() else {
        return;
    };
    if !telegram_token.trim().is_empty() && !telegram_chat.trim().is_empty() {
        let url = format!("https://api.telegram.org/bot{}/sendMessage", telegram_token.trim());
        let _ = client
            .post(url)
            .json(&serde_json::json!({"chat_id": telegram_chat.trim(), "text": text}))
            .send()
            .await;
    }
    if !discord_url.trim().is_empty() {
        let _ = client
            .post(discord_url.trim())
            .json(&serde_json::json!({"content": text}))
            .send()
            .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collects_valid_node_profile() {
        let p = collect_node_profile(8792);
        assert!(p.cpus >= 1);
        assert_eq!(p.port, 8792);
        assert!(p.weight >= 1);
        let small = FarmNodeInfo { cpus: 4, ram_gb: 16.0, weight: 2, ..p.clone() };
        let big = FarmNodeInfo { cpus: 32, ram_gb: 128.0, weight: 12, ..p };
        assert!(weighted_chunk_size(10, &big) > weighted_chunk_size(10, &small));
    }
}
