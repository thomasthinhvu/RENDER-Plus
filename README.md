# RENDER+

**English** | [Tiếng Việt](README.vi.md)

**Fast, portable local chunked renderer, hardware-accelerated Live Nuke manager & cross-OS LAN render farm for Foundry Nuke 12–18.**  
Built on top of **RENDER+ (v1.0.45)** with full portable architecture, standalone `.nk` drag-and-drop, 3-tier Live Nuke hooking, Kitsu pipeline sync, Hardware Turbo Boost, Smart Local Cache, and Farm 2.0 auto-discovery + Slave Service.

![RENDER+ window](docs/screenshot.png)

**Version 3.00** (RENDER+ Rust + Tauri v2 · Base JKrender 1.0.45) · Nuke 12+ · Windows · macOS · Linux

## What's New in RENDER+

- **100% Portable & Standalone**: All `settings/`, `log/`, `lib/`, and `live_bridge/` data live right next to `TRender.py` (falling back to `~/.nuke/TRender` only if read-only). Double-click `RENDER+.bat` (Windows), run `./RENDER+.sh` (macOS/Linux), or `python run_app.py` to launch anytime without opening Nuke first.
- **Render on Farm & Lightweight Slave Service (`trender_slave.py`, `trender_farm.py`)**:
  - Dedicated **Render on Farm** button next to `Render | Pause | Stop`, **Scan LAN** auto-discovery (UDP `:8791` + TCP `:8792`) across Windows/macOS/Linux, and **Built-in Slave** mode.
  - 1-click **Install Slave** menu on the `Farm` tab installs a silent auto-start background Slave Service or exports a compact **Portable Slave Installer `.zip`**.
  - Slaves download `snapshot.nk` over HTTP, remap paths in RAM, render to local temp (`farm_write_override`), and upload finished frames directly back to Master's Write destination.
- **Drag & Drop `.nk` / `.nknc` / `.nkind`**: Drop any Nuke script onto the window (or use **Open .nk…** / **Paste Path**) to inspect `Write`, `Write2`, `DeepWrite`, `WriteGeo`, `WriteTank`, and `SmartVector` nodes (including nested `Group` nodes) without Nuke GUI.
- **3-Tier Live Nuke Hook (From Live Nuke)**:
  - **Tier 1 (Live Bridge)**: Local HTTP/JSON bridge inside Nuke GUI reads live Write nodes (even unsaved scripts), clears Nuke cache, and inserts `Read` nodes directly back into the Nuke DAG.
  - **Tier 2 (Zero-Install OS Detect)**: Automatically detects running Nuke GUI processes, window titles, command lines, `~/.nuke/recent_files`, and newer `.nk.autosave` files even without installing any Nuke plugin.
  - **Tier 3 (1-Click Hook Installer)**: Install or uninstall `nuke.pluginAddPath(...)` in `~/.nuke/init.py` (with automatic backup) directly from **Settings → Nuke & Live Hook**.
- **Extended Worker Flags & Controls**: `--nukex`, `--use-local-file-cache` (enabled by default), Proxy Mode (`-p`), Auto-Update Localization, GPU Index (`--gpu N`), Frame Step (`x2`, `x5`…), Auto-Detect Nuke executables (Nuke 13–18), and automatic output directory creation.
- **Presets, Batch Export & Quick Actions**: Save/load render presets (`settings/presets.json`), copy direct CLI commands, export standalone `.bat` / `.sh` batch scripts, enable **Always on Top**, and receive a **Render Finished Popup** with **Insert Read in Nuke** and **Open Output Folder**.

## Core RENDER+ Features (Preserved)

- ⚡ **Multi-Process Chunked Rendering**: Splits frames dynamically across several Nuke processes (`1.3–5×` faster than a single Nuke), shrinking chunks toward the end so all workers finish together.
- 🧪 **Test this script…**: Benchmarks Processes × Threads × Cache setups on sample frames to find the fastest configuration for your workstation.
- ✅ **Frame & Pixel Verification**: Detects missing, empty, truncated, NaN/inf, black, solid-color, or duplicate frames in EXR/PNG/JPEG/TIFF/DPX RGB channels, plus `ffmpeg`/`ffprobe` movie checks and zoomable EXR/movie preview.
- 🛡️ **RAM & VRAM Guard**: Monitors per-process RAM and GPU VRAM (NVIDIA, AMD, Intel Arc, Apple Silicon), reloads leaking processes, and prevents out-of-memory crashes.
- 🔌 **Pipeline Render Hooks**: Runs `beforeRender`, `afterRender`, and per-frame hooks cleanly across workers with timeline visualization.

## Installation & Usage

### Option 1: Portable Standalone App

1. Place the `TRender` folder anywhere (local drive, USB, or shared folder).
2. Double-click `RENDER+.bat` (Windows) or run `./RENDER+.sh` / `python run_app.py` (macOS/Linux).
3. Drag and drop `.nk` files, click **From Live Nuke**, or click **Open .nk…**.

### Option 2: Inside Foundry Nuke (Menu & Tier 1 Live Bridge)

- Open **Settings → Nuke & Live Hook** in `RENDER+` and click **Install Nuke Hook** (1-click), **or** add `nuke.pluginAddPath(".../RENDER+")` to `~/.nuke/init.py`.
- Inside Nuke: **RENDER+ → Render Selected Write(s)** (`Ctrl+Alt+R`) or **Open RENDER+ Standalone** (`Alt+Shift+R`).

## Changelog

See [CHANGELOG.md](CHANGELOG.md) for the full release history.

## My Modification update

- [26-12-27]
  - **Version 3.51:** Added pure-Rust **AppVault In-App Updater** (`rust/src/net/app_vault.rs` — RFC 2104 HMAC-SHA256 signing, 60s single-use ticket, SHA-256 verification, versioned downloads in `updates/`); upgraded PersonalAgent bridge to **protocol v2.0** (`GET /capabilities`, `recommended_action: "accept"|"queue"|"defer"` backpressure hint + empirical `eta_secs` in `GET /status`, 60s `request_id` idempotency cache, `POST /jobs/autofix_write` with `.autofix_bak`); added **Render Telemetry History** (`rust/src/engine/history.rs`); expanded PersonalAgent Drop-in Plugin to **14 typed tools** (`jkrender_capabilities`, `jkrender_autofix_write`); versioned release binaries (`RenderPlus3.5.1.*`) so previous builds are never overwritten.
  - **Version 3.50:** Integrated **PersonalAgent** via authenticated loopback HTTP bridge (`rust/src/net/agent_bridge.rs`, `127.0.0.1:0` ephemeral, constant-time `X-Agent-Token`, stale-instance pruning in `instances.json`, `POST /api/instances/register` & `/unregister`, 12 typed T0/T1/T2 tools, zero `exec`/`shell` endpoints, `dry_run=true` default + `state_hash` 409 drift guard + `queue.json.bak` backup, async `submit -> job_id -> status/cancel/log_tail`) and hot-reloadable Drop-in Plugin (`~/.personal-agent/plugins/jkrender/`); hardened concurrency, locks & sockets (unique UUID temp files in `atomic_write_string`, `Semaphore(16)` + `3s` I/O timeouts + `spawn_blocking` in `farm.rs`, `JobRunGuard` double-submit guard, lock-free disk I/O in `save_queue`, single-emit `vram_wait`, bounded 1-shot CPU-only CUDA OOM fallback); added **Stop/Remove instant process-tree kill** (`stop_and_kill_jobs`), fast parallel **Live Nuke** (`JoinSet` + `sysinfo`), **Auto Adaptive VRAM Guard & Light-Script Fast-Path**, **Auto-match Nuke version per job** from `.nk` line-1 header (nearest-higher backward compatibility & typed `settings.nuke_executables` fix), **`.mov` single-chunk & strict `Done` verification** (`build_chunks_for_job`, `resolve_final_job_state`, `render_range` output checks), **Heavy `.mov` 30s GPU concurrency guard** (`serialize_single` 1 shot at a time), **Batch Shots `.nk` naming & Version dropdown**, **`Publish` → `Send To Data`**, and collapsed/colorized logs (`Local Cache HIT` green excluding path, warnings yellow, errors red).
- [26-12-25]
  - **Version 3.42:** Persisted Kitsu login permanently in `settings/kitsu_auth.json` (separated from `settings.json` so saving Settings never wipes tokens), added automatic JWT refresh (`/auth/refresh-token`) + silent re-login fallback on app restart, and added **Sign Out** button (`kitsu_logout`) in the Kitsu Login modal.
  - **Version 3.41:** Fixed `.mov` / video container rendering in Rust scheduler (`is_movie()` enforces a single `C01` chunk, 1 Nuke worker with boosted CPU threads/RAM, and `RANGE` IPC instead of per-frame `RENDER` so output files have valid `moov` atoms and render much faster); added multi-path Nuke executables list (`+` button, OS-aware `browse_nuke_executable` for `.exe`/`.app`/binary) in **Settings → Nuke & Live Hook** with automatic version matching from **From Live Nuke**.
  - **Version 3.40:** Added **Compact Mode ↔ Full Mode** toggle (diagonal double-arrow button, `640px` compact width), single-row **CPU threads** strip, draggable **Log** splitter replacing the frames table in Compact Mode, gear-icon **Settings** tab next to `Farm`, and **HyperGlass (`#hg`)** Theme controls (`Frost`/`Tint`/`Refraction`/`Saturation`/`Surface` with `HG_DEFAULT [52, 50, 67, 62, 50]`, `Flat Maximized`, `Freeze Behind`); recolored app icons to `#cf1b1b`; enabled **Binary IPC** (`tauri::ipc::Response`), LRU `PlanarRgb`/`CubeLut` caches, 1D transfer LUTs + `rayon` parallel grading/QC, `lto = "fat"` + `panic = "abort"`; added 3-OS (Windows/macOS/Linux) GitHub Actions release workflow.
- [26-12-16]
  - **Version 3.30:** Added **Hyper-Engine 4.0** zero-stall inter-shot transition (moved `check_frames`/`check_pixels` to async background thread, added Lookahead Pre-Localize for next queued shot, and `LOAD` warm script reload in `trender_worker.py` for Nuke 12–18 across Win/macOS/Linux); fixed `--gpu <index>` + forced `useGPUIfAvailable` across all GPU nodes/groups + plugin thread clamping (`OMP/MKL/TBB/OPENBLAS_NUM_THREADS`); and fixed OpticalFlares license discovery (`OPTICAL_FLARES_LICENSE_PATH` + worker `cwd`).
  - **Version 3.21:** Added **Farm 3.0 Rust Native** (UDP `:8791` beacon responder, Built-in Slave `:8792` with **Idle-Only** workstation mode, Weighted Dynamic Chunking, 1-click **Install Slave Service**, and **Mobile Web Monitor** `:8788`); added **Channel View** (`RGB`/`R`/`G`/`B`/`Alpha`/`Luma`), interactive draggable **A/B Wipe**, Parallel Pre-Localize (`rayon`), and **`Ctrl+K` Command Palette**.
  - **Version 3.20:** Added **Skip-on-Fail Circuit Breaker** (auto-skips a failing shot after 3 consecutive frame errors, advances `auto_next`, and adds **Retry Failed**); fixed Kitsu `/settings/task-status` endpoint, clickable top-right `KITSU` Login/Project badge, and live Kitsu status dropdowns with `No Change`; fixed `.9TRD FRAME` parsing for live Shot Card, 8 Summary Tiles, `Chunks` (`Done`, `s/frame`), and clean `Writing ...` logs; added `ResizeObserver` HiDPI fullscreen canvases, 120-frame LRU Output Player with mouse-drag jog/shuttle scrub and `Space`/`←`/`→`/`Delete` shortcuts; implemented Data Kitsu Tools TCP IPC **Publish**; fixed **Clear**/**Clear Done**, added **Paste .nk List…** & **Clear** in Batch Shots, kept `Tiếng Việt`/`English` in Manuals, and added the **Changelog** sub-tab in `INFO`.
- [26-12-15]
  - **Version 3.00 (RENDER+ Rust + Tauri v2):** Ported core desktop app, `.nk` parser, Pre-Flight & Write Auto-Fix, Batch Shot Scanner (`rayon`), 1-pass copy+hash (`xxh64`/`crc32`/`sha256`), Smart Local Cache EXR Auto-Heal, native pure-Rust OpenEXR + SoA 3D LUT + Pixel QC, Hardware Telemetry & Turbo (`600 W` / `83 °C`), 3-tier Live Nuke, Farm 2.0 LAN scan, KITSU DOCKER SSO, and live `shared_theme.json` sync to `#![forbid(unsafe_code)]` Rust + Tauri v2 (`rust/`, `opt-level = 3`, `lto = "thin"`, silent `CREATE_NO_WINDOW` subprocesses, 20 Hz throttled IPC); added `RENDER+_RUST.bat`, `RUN_RUST_DEV.bat`, and `TEST_RUST.bat`.
- [26-12-07]
  - **Version 2.01:** Moved **OpenRV** next to `Open folder` with bold `Publish` orange styling; wrapped `Render | Pause | Stop` in `RenderControlFrame` (solid orange border when idle, animated marching red dashed border while rendering); fixed **Color / LUT** live preview across `sRGB`/`Rec.709`/`ACES`, Exposure, and `.cube`/`.3dl` (including FFmpeg & pure-Python fallbacks) + 1-click **Install numpy & OpenEXR**; and added illustrated Vietnamese manual (`docs/JKrender_manual_vi.pdf`) in **Manuals**; and preloaded Nuke native video codecs (`movReader`/`movWriter`) in `jkrender_worker.py` + worker `PATH` ordering to prevent OFX DLL conflicts; matched `Disk / network` graph colors to `VRAM` orange-gold; and fixed Smart Local Cache reading `preferences.localCachePath` from the active Nuke version & Read node's frame range; and prevented duplicate Kitsu comments when re-rendering the same shot version (`jkrender_kitsu.py`).
- [26-12-05]
  - **Version 2.00 (Pro):** Added **Queue Pro & Pre-Flight Validator** (`jkrender_preflight.py`, `Select All/Done`, `Clear Done`, `←/→` reorder, `Wait for Shot` dependency, `Start at` timer, `Sleep/Shutdown` after queue); **Visual QC & Auto-Review** (`jkrender_qc.py` `NaN/Inf`/`black_flash`/`flicker` detection, FFmpeg burn-in Review MP4 export & Kitsu preview upload, interactive **A/B Wipe** in preview); **3-OS Mini Render Farm** (`jkrender_farm.py` + `jkrender_node.py` LAN Master/Node, `Farm` tab, in-memory Cross-OS `win|mac|linux` path mapping); and **Remote Monitor & Analytics** (`jkrender_notify.py` Telegram/Discord + Mobile Web Monitor `:8788`, `jkrender_analytics.py` SQLite render history).
- [26-12-03]
  - **Version 1.22:** Styled **From Live Nuke** bold; added **Split-Privilege Elevated Turbo Helper** (`jkrender_turbo_helper.py` + 1-click **Install Silent Admin Helper** so GUI & Nuke workers keep `W:/` & `Y:/` mapped drives, Drag & Drop, and Live Nuke while GPU 600 W runs elevated with 0 UAC prompts) + Live Nuke UNC fallback; added **Hardware Turbo Boost** (`jkrender_turbo.py` — 600 W GPU power limit during render with 83 °C thermal failsafe & auto-restore, Windows Ultimate Performance plan, 1 ms timer resolution, optional MSI Afterburner profiles, and `all_turbo` CPU affinity across all P+E threads); added **Smart Nuke Local Cache** (`jkrender_local_cache.py` — remaps only network/UNC/POSIX-mount Read nodes to Nuke's `localCachePath`, pre-localizes missing frames when `Auto-Update Localization` is enabled, leaves local SSD reads untouched, and adds **Local Cache (Win / macOS / Linux)** + **Network Mounts** settings for 3-OS render farms); added full **Nuke 12 (Python 2.7)** compatibility across worker and Nuke GUI integration modules; and fixed **Proxy Mode (-p)** off to explicitly force `Root.proxy = False` in workers so scripts saved with Proxy enabled render at full resolution without `You must specify a proxy file name to write to.`; enabled **Auto-Next Queue** by default with end-of-batch popup; and added **per-card checkboxes + `Shift/Ctrl+Click`** for multi-shot **Publish (N)** to Data Kitsu Tools.
  - **Version 1.21:** Merged the original `Donation` and `Author` tabs into a single **Credit to Jan Kanta (JKrender)** button inside the new **INFO** tab, featuring Thomas Thinh Vu's contacts, Binance QR, and BSC wallet address.
  - **Version 1.20:** Added deep hardware optimization & anti-thrashing engine (`jkrender_hw.py`): **Staged GPU Ramp-Up** (measures real per-worker VRAM before scaling up), **WDDM Shared GPU Memory** thrashing detection, **Sticky VRAM Cap** (prevents kill/respawn loops), **Hybrid CPU P-Core Affinity & Worker Priority**, plugin thread clamping (`OMP/MKL/TBB_NUM_THREADS`), soft GPU/Blink cache clearing between chunks (`CLEAR_GPU`), **Apply Smart Hardware Plan** profiler, and fixed `--use-local-file-cache` on Nuke 13 and older.
- [26-12-02]
  - **Version 1.11:** Added **Copy path** button (next to `Open folder` and `Delete` to copy shot folder path), **OpenRV** launcher button + Settings path, bold **Publish** button sending shots directly into **Data Kitsu Tools** (`Kitsu-Data-tools2.0`), **Color** tab (right of `Details`) with **sRGB**, **Nuke Default (Rec.709)**, **ACES**, Exposure EV, `.cube`/`.3dl` LUTs & live mini preview, and **Kitsu Auto-Update** on render completion (`*prep*` → `Prepare` / `WIP (ĐagLàm💪)`, `*comp*` → `Compositing` / `WIP (ĐagLàm💪)`).
  - **Version 1.10:** Fixed an issue where submitting a `1-76` frame range from **From Live Nuke** / **Open .nk…** rendered `0-76` due to global `slate` default; `WritePickerDialog` now defaults `Slate frame` to off, persists per-job `slate` in `job.json`, and `RenderEngine.default_range()` respects per-job `slate` and `frame_step` cleanly.
- [26-12-01]
  - **Version 1.03:** Added a **Clear** button next to **Paste Path** in `RENDER+` (`_on_clear_all_tasks`) to clear all render tasks from the queue at once.
  - **Version 1.02:** Added `_exr_preview_ffmpeg` fallback and bundled KPM FFmpeg discovery in `RENDER+.py` so the Output EXR preview works without `numpy` or `OpenEXR`.
  - **Version 1.01:** Upgraded RENDER+ (v1.0.45) to **RENDER+** — 100% portable architecture (`jkrender_paths.py`, `run_app.py`, `RENDER+.bat`/`.sh`), standalone mode with drag-and-drop `.nk`/`.nknc`/`.nkind` parser (`jkrender_nk_parser.py`), 3-tier Live Nuke Hook (`jkrender_live_nuke.py` with HTTP bridge, zero-install OS/autosave detection, and 1-click `~/.nuke/init.py` installer), worker flags (`--nukex`, `--use-local-file-cache`, `-p`, localization, GPU index, frame step), render presets & batch `.bat`/`.sh` export (`jkrender_api.py`), Insert Read in DAG, finished popup, and `always_on_top` mode.

## License

This project is licensed under the [MIT License](LICENSE).
