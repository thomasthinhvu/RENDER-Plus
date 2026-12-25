# Changelog

## 3.30 (RENDER+ Hyper-Engine 4.0 · Force GPU · Zero-Stall Pre-Warm) — 2026-12-16

- **Zero-Stall Shot Transition & Lookahead Pre-Warm (`lib.rs`, `scheduler.rs`)**: Moved `check_frames` + `check_pixels` to an async background thread so `auto_next` starts the next shot in `< 50 ms` without blocking `jobs.lock()`; added background Lookahead Pre-Localize for upcoming queued shots and `LOAD` warm script reload support in `trender_worker.py` (Nuke 12–18, Win/macOS/Linux).
- **Force GPU (`--gpu <index>` + `useGPUIfAvailable`) & Thread Clamping**: Passed `--gpu <gpu_index>` + `TRENDER_FORCE_NODE_GPU=1` to enable `useGPUIfAvailable` across all Nuke 12–18 nodes/groups; clamped `OMP`/`MKL`/`TBB`/`OPENBLAS_NUM_THREADS` to worker threads; selected 3-OS `local_cache_win`/`mac`/`linux` automatically.
- **OpticalFlares / Plugin License & `cwd` Fix (`scheduler.rs`)**: Set worker `current_dir` to Nuke's executable folder and auto-discovered `OpticalFlaresLicense.lic` (`~/.nuke/nuke/script/DLL` / `~/.nuke`) via `OPTICAL_FLARES_LICENSE_PATH` & `VIDEOCOPILOT_LICENSE_PATH`.

## 3.21 (RENDER+ Farm 3.0, A/B Wipe, Channel View & Command Palette) — 2026-12-16

- **Farm 3.0 Rust Native (`farm.rs`)**: Added UDP `:8791` beacon responder, Built-in Slave HTTP server (`:8792`) with **Idle-Only Workstation Mode**, Weighted Dynamic Chunking (`compute_node_weight` / `weighted_chunk_size`), 1-click **Install Slave Service** (Win/macOS/Linux), and **Mobile Web Monitor** (`:8788`).
- **Pro Output Inspection & Pre-Localize**: Added **Channel View** (`RGB`, `R`, `G`, `B`, `Alpha`, `Luma`) in `exr_color_qc.rs`, interactive draggable **A/B Wipe** (`A/B`, `Pick B…`), **Parallel Pre-Localize** (`pre_localize_script_reads` via `rayon`), and **`Ctrl+K` Command Palette**.

## 3.20 (RENDER+ Fault-Tolerant Queue, Smooth Player & Kitsu Status Picker) — 2026-12-16

- **Skip-on-Fail Circuit Breaker & `Retry Failed`**: Automatically aborts a failing shot after 3 consecutive frame errors (configurable in Settings), skips Kitsu auto-update for that shot, advances `auto_next` to the next queued shot, highlights failed cards in red, and adds **Retry Failed** to the batch-finished popup.
- **Kitsu API Fix, Clickable Badge & Live Status Dropdowns**: Fixed Kitsu `/settings/task-status` endpoint, made the top-right `KITSU` badge open Login/Project selector directly, loaded open projects, and replaced `*prep*`/`*comp*` status inputs with live Kitsu dropdowns featuring `No Change` first.
- **Worker `TRD FRAME` Parsing & Clean Log**: Fixed `.9TRD FRAME` concatenation so Shot Cards, all 8 Summary Tiles (`Frames`, `Elapsed`, `Remaining`, `Speed`, `Frame time`, `Nuke processes`, `Check frames`, `Check pixels`), and `Chunks` (`Done`, `s / frame`) update live; filtered stdout logs to show only `Writing ... took ...`.
- **Smooth Output Player, HiDPI Fullscreen & Shortcuts**: Added `ResizeObserver` HiDPI canvas scaling, 120-frame `ImageBitmap` LRU cache, latest-wins IPC coalescing, FPS-synced Play with 3-frame prefetch, left-mouse-drag horizontal jog/shuttle scrubbing, and `Space` / `←` / `→` / `Delete` shortcuts.
- **Real Publish TCP IPC, Batch Clear, Paste `.nk` List & INFO Changelog**: Implemented direct Data Kitsu Tools TCP IPC (`.ipc_port.json`), fixed `Clear` / `Clear Done`, added **Paste .nk List…** and **Clear** in Batch Shots, trimmed `Manuals` to `Tiếng Việt` + `English`, and added the **Changelog** sub-tab inside `INFO`.

## 3.10 (RENDER+ VIP Pro Max — Zero-Freeze & Full Kitsu/Session Persistence) — 2026-12-15

- **Push-Based `queue-snapshot` & Background Telemetry Stream**: Eliminated the 50 ms `queue-updated -> get_initial_state()` IPC storm (which re-ran HTTP SSO probes, `Program Files` scans, and `ffmpeg` spawns) and replaced 1 s blocking `nvidia-smi` + `ProcessesToUpdate::All` polling with a single persistent `nvidia-smi -l 1` stream + scoped worker PID refresh pushing `hw-telemetry` events.
- **100% Settings & Session Persistence (`session.json` + Atomic Writes)**: Debounced auto-save for all Settings, Job budget defaults, Color/LUT controls, splitter sizes, active tabs, selected shots, `Pin`, `Start at`, and window geometry/maximized state, flushed atomically (`.tmp` + rename) on `CloseRequested`.
- **Full Kitsu REST Auto-Update & Batch Kitsu Filter (`kitsu_client.rs`)**: Wired `auto_update_kitsu_after_render` (`*prep*` -> `Prepare`, `*comp*` -> `Compositing`, `WIP (ĐagLàm💪)`, version-aware duplicate comment guard) + `Test Kitsu Update` button + `Filter Kitsu…` modal in Batch Shot Scanner.
- **Full Render Lifecycle & Protection**: Added `auto_next` queue continuation, `AFTER` hook dispatch, Staged GPU Ramp-Up, auto `check_frames` / `check_pixels` on finish, Hardware Turbo auto-activate/idle-restore, cached Windows `DriveType` check in `local_cache.rs`, and `RenderFinishedPopup` + completion chime.
- **VIP Pro Max UX**: Added Tauri Drag & Drop, shot card Context Menu, FrameMap render-time heatmap, Fullscreen Big Preview (`Esc` to close), Review MP4 export (`ffmpeg`), and Credit/Donation modal.

## 3.00 (RENDER+ Rust + Tauri v2) — 2026-12-15

- **Rebrand to `RENDER+` (`rust/`, `#![forbid(unsafe_code)]`)**: Native Rust + Tauri v2 desktop app (`RenderPlus.exe`) with `opt-level = 3`, `lto = "thin"`, `codegen-units = 1`, zero-build WebView UI (`rust/ui/`), preserving 100% of `TRender+` settings (`settings/settings.json` lossless round-trip) and Nuke 12–18 compatibility (`trender_worker.py`, `TRender_NukeIntegration.py`).
- **KITSU DOCKER SSO & `shared_theme.json` Live Sync**: 3-tier automatic Kitsu SSO (`env` → `:47900` → `~/.kitsu_docker/kitsu_session.json`) and live `notify` file watcher on `~/.kitsu_docker/shared_theme.json` pushing instant CSS theme updates.
- **Silent Subprocesses, 1-Pass Copy+Hash & Throttled IPC**: Enforced `CREATE_NO_WINDOW (0x08000000)` on all Windows child processes; `1 MB` streaming 1-pass copy+hash (`xxh64`/`crc32`/`sha256`) with Smart Local Cache Auto-Heal for corrupt EXR frames; 20 Hz coalesced IPC progress bus (`ipc_bus.rs`).
- **Native Pure-Rust OpenEXR + SoA 3D LUT + Pixel QC**: Decodes EXR directly into SoA planar RGB buffers with trilinear `.cube` LUT grading, Exposure EV, sRGB/Rec.709/ACEScg, and `nan_inf`/black/solid QC without requiring `numpy` or `OpenEXR`.
- **Batch Launchers & Test Runner**: Added `RENDER+_RUST.bat`, `RUN_RUST_DEV.bat`, and `TEST_RUST.bat`.

## 2.10 (TRender+ Farm 2.0) — 2026-12-11

- **Full Rebrand to `TRender+`**: Renamed modules, environment variables (`TRENDER_*`), IPC protocol (`TRD`), entry launcher (`TRender.py`, `TRender+.bat`, `TRender+.sh`), integration hooks (`TRender_NukeIntegration.py`), and icon (`TR`), while keeping original **Credit to Jan Kanta (JKrender)** and legacy settings migration intact.
- **Dedicated `Render on Farm` Button (`TRender.py`)**: Added a dedicated blue **Render on Farm** button next to `Render | Pause | Stop`, keeping local rendering separate from multi-node farm dispatch.
- **Lightweight Cross-Platform Slave Daemon & Auto-Start Service (`trender_slave.py`)**:
  - Added **Install Slave** button & menu on the `Farm` tab to install/uninstall a silent background auto-start **Slave Service** (`TRenderPlus_Slave` Scheduled Task/Startup on Windows, LaunchAgent on macOS, systemd user service on Linux) or export a compact **Portable Slave Installer `.zip`**.
  - Added **Built-in Slave** toggle so any running `TRender+` GUI can also accept farm chunks over LAN without manual setup.
- **LAN Auto-Discovery (`Scan LAN` in `trender_farm.py`)**: Discovers any Windows, macOS, or Linux workstation running `trender_slave.py` or `TRender+` GUI via UDP broadcast (`:8791`) and `/24` HTTP probe fallback (`:8792`), populating Node, OS, IP, Nuke version, CPU/RAM, State, and Source with per-node enable checkboxes.
- **Hybrid `.nk` Snapshot + Slave Temp Write & Frame Upload (`trender_farm.py`, `trender_slave.py`, `trender_worker.py`)**: Master hosts `snapshot.nk` over HTTP; Slaves remap Read/OCIO paths in RAM, override Write outputs (`farm_write_override` + `beforeRender` guard) to Slave's local temp folder, render chunks, and stream completed frame bytes back to Master's designated Write destination atomically.
- **Batch Shot Scanner & Multi-`.nk` Queue Importer (`trender_batch_scan.py`, `trender_ui_plus.py`, `trender_kitsu.py`, `TRender.py`)**: Added **Batch Shots…** button plus folder/multi-`.nk` Drag & Drop with filename-only multi-threaded `os.scandir` listing (`0` `.nk` opens during scan), strict `*_v##.nk` shot filtering (rejecting `autosave`, `bak`, `bckp`, `~`, `snapshot_`), persistent CSV index caching + instant Quick Refresh for new versions, lazy `.nk` parsing only for selected shots (via **Inspect Selected** or on Add), 2-level Version Selector menu, `Paste Shot List…`, optional **Kitsu Filter…**, and 1-click batch add to Queue / Render Now / Render on Farm.
- **Pre-Flight Write Mismatch Guard & 1-Click Auto-Fix (`trender_preflight.py`, `trender_worker.py`, `trender_ui_plus.py`, `TRender.py`)**: Detects when a Write node's output path points to a different shot or older version than the `.nk` filename (both in `WritePickerDialog` and right before Render / Render on Farm), suggests the exact corrected path, and provides 1-click **Auto-Fix & Render** (`write_path_override` + optional `.nk` patch with `.autofix_bak` backup).
- **Anti-Freeze Async Render Start, Done Card Muted Style & Multi-Publish Fix (`TRender.py`, `trender_preflight.py`)**: Fixed `open_nukes()` shared 0.35s deadline, parallelized Read probing in `validate_nk_script()`, moved pre-start I/O, `pre_localize_script_reads()`, and `_slow_tick()` Turbo checks off the GUI thread to prevent UI "Not Responding" freezes; styled `done` `RenderCard`s with muted `#252d25` background + italic strikethrough text; preserved multi-shot `picked` selection when clicking **Publish** or toolbar buttons in `eventFilter`.
- **Responsive Multi-Row Compact Queue (`TRender.py`)**: `CardsScroll` now uses `FlowLayout` to wrap shot cards into compact shot-name-first rows (`set_compact(True)` hiding Write/status rows, shrinking card width to `184px`/`164px`) and auto-expands up to **50% of window height** with vertical scrolling for hundreds of queued shots.
- **Clean Session Queue Persistence (`TRender.py`)**: Preserves loaded shot cards, selection, and order in `queue.json` across normal restarts without false crash warnings.

## 2.01 (JKrender+ Pro) — 2026-12-07

- **OpenRV Button & Render Control Frame**: Moved **OpenRV** next to **Open folder** in both `Output` (Frames) and `Movie` toolbars with bold `Publish`-matching orange styling; wrapped `Render | Pause | Stop` in `RenderControlFrame` (solid orange border when idle, animated marching red dashed border while rendering).
- **Color / LUT Preview Fix & Dependency Installer (`jkrender_color.py`, `JKrender.py`)**: Fixed `apply_lut_to_qimage()` and FFmpeg EXR fallback so changing `Color space` (`sRGB` / `Rec.709` / `ACES`), `Exposure`, or `.cube`/`.3dl` LUTs updates the preview immediately (with or without `numpy`), and added a 1-click **Install numpy & OpenEXR** button in the `Color` tab to unlock native EXR preview and `Check pixels`.
- **Vietnamese Illustrated Manual (`docs/JKrender_manual_vi.pdf`)**: Added **Tiếng Việt** (`vi`) to the `Manuals` tab, translating the English manual and documenting all JKrender+ Pro features with annotated UI screenshots.
- **Native Video Codec Preload (`jkrender_worker.py`, `JKrender.py`)**: Preloads `movReader`, `movWriter`, `ffmpegReader`, and `ffmpegWriter` before `nuke.scriptOpen()` and prepends the Nuke installation & `plugins/` folder to worker `PATH` on Windows, preventing OFX plugins (e.g. Mocha Pro) from breaking `movReader.dll` loading.
- **Disk / Network Graph Color & Smart Local Cache Fix (`JKrender.py`, `jkrender_local_cache.py`, `jkrender_worker.py`)**: Matched `Disk / network` graph write/read colors to `VRAM` orange-gold; fixed Smart Local Cache picking the wrong Nuke version's `preferences*.nk` when `nuke_version` was empty by reading `preferences.localCachePath` directly inside the worker and parsing version from `nuke_exe` + checking each Read node's own frame range.
- **Kitsu Duplicate Comment Prevention (`jkrender_kitsu.py`)**: Checks `GET data/tasks/<id>/comments` and in-memory history before posting: re-rendering the same shot/version skips duplicate comments, while bumping to a new version still posts the new path.

## 2.00 (JKrender+ Pro) — 2026-12-05

- **Queue Pro & Pre-Flight Validator (`jkrender_preflight.py`)**:
  - Added Queue Pro toolbar: `Select All`, `Select Done`, `Clear Done`, `←` / `→` priority reorder, `Pre-Flight`, `Start at HH:mm` scheduler, and `After Queue: Do Nothing / Sleep PC / Shutdown PC` (60 s cancellable countdown).
  - Added per-card `Wait for Shot…` job dependency (`depends_on`) in card context menu & `RenderManager`.
  - Pre-flight `.nk` scan detects missing `Read` media, low disk space, and heavy GPU/temporal nodes before spawning Nuke.
- **Visual QC, Auto Review MP4 & A/B Wipe (`jkrender_qc.py`, `jkrender_kitsu.py`, `ZoomView`)**:
  - Smart Pixel Anomaly detector (`nan_inf`, `black_flash`, `flicker`).
  - FFmpeg Review MP4 exporter with burn-in metadata + optional auto-export & preview upload to Kitsu comments (`upload_preview_file`).
  - Interactive **A/B Wipe** split-screen compare (`A/B`, `Pick B…`) directly inside the Output preview.
- **3-OS Mini Render Farm (`jkrender_farm.py`, `jkrender_node.py`, `jkrender_worker.py`)**:
  - Cross-OS Path Mapping (`win | mac | linux`) applied in worker RAM without altering `.nk` files on disk.
  - LAN `FarmMasterServer` + standalone `jkrender_node.py` worker + **Farm** tab with live node metrics and auto-failover.
- **Remote Monitor & Analytics (`jkrender_notify.py`, `jkrender_analytics.py`)**:
  - Telegram Bot & Discord Webhook notifications on queue finish, plus LAN Mobile Web Monitor (`:8788`) with Pause/Resume/Stop.
  - SQLite render history (`settings/render_history.db`) tracking `frames/min` per node signature to recommend the fastest `Processes × Threads × Cache`.

## 1.22 (JKrender+) — 2026-12-03

- **Bold `From Live Nuke` Button**: Styled `From Live Nuke` with bold white-on-blue emphasis matching `Publish`.
- **Hardware Turbo Boost (`jkrender_turbo.py`)**:
  - Added GPU Power Limit boost during render (default **600 W**, clamped to VBIOS limits, UAC-elevated when needed) with **83 °C** thermal failsafe cutoff and automatic restore to default on idle/exit.
  - Added Windows **Ultimate Performance** power plan activation (100% CPU core unparking, PCIe ASPM off, 1 ms timer resolution), optional MSI Afterburner render/idle profiles, and **All Cores Turbo (`all_turbo`)** CPU affinity using all P+E threads (e.g. 32 threads on i9-13900K).
- **Smart Nuke Local Cache (`jkrender_local_cache.py`)**:
  - Automatically detects `NETWORK_REMOTE` drives, UNC paths (`//...`), macOS/Linux network mounts (`smbfs`, `nfs`, `cifs`, `afpfs`, etc.), and user-configured `Network Mounts` prefixes vs local SSDs; local SSD Read nodes are left untouched.
  - Remaps network Read/DeepRead/ReadGeo nodes in workers to Nuke's `localCachePath` (Windows `X_/...`, UNC `__...`, and macOS/Linux POSIX `/...`) when cached frames are fresh, and pre-localizes missing/outdated network frames in parallel when `Auto-Update Localization` is enabled.
  - Added **3-OS Local Cache** settings (`Local Cache (Win)`, `Local Cache (macOS)`, `Local Cache (Linux)`, and `Network Mounts`) for mixed Windows/macOS/Linux render farms.
- **Full Nuke 12 (Python 2.7) Support**: Made `jkrender_worker.py`, `jkrender_local_cache.py`, `JKrender_NukeIntegration.py`, `jkrender_paths.py`, `jkrender_nk_parser.py`, and `jkrender_live_nuke.py` Python 2.7 compatible.
- **Split-Privilege Elevated Turbo Helper (`jkrender_turbo_helper.py`)**: Keeps `JKrender+` GUI, Nuke workers, OpenRV, and Kitsu Tools in the normal user session (preserving Windows mapped drives `W:\`, `Y:\`, Explorer Drag-and-Drop, and Live Nuke detection), while running NVIDIA GPU Power Limit (`600 W`) / Thermal Failsafe / Restore in an isolated local `127.0.0.1` helper with token auth and a 1-click **Install Silent Admin Helper** (`JKrenderPlus_Turbo` Scheduled Task) for 0 UAC prompts.
- **Live Nuke Mapped-Drive UNC Fallback (`jkrender_live_nuke.py`)**: Automatically falls back to `HKCU\Network\<Drive>\RemotePath` UNC paths if a mapped drive letter is inaccessible during Tier 2 script resolution.
- **Auto-Advance Queue & End-of-Batch Popup**: Enabled `auto_next` (`Start next render when one ends`) by default and deferred `RenderFinishedPopup` so it only pops up once all queued/running renders finish instead of after every individual shot.
- **Multi-Shot Checkbox Selection & Batch Publish**: Added a selection checkbox (`pick_cb`) to each `RenderCard` (alongside `Shift/Ctrl+Click`), dynamically showing `Publish (N)` and sending all selected shot names to Data Kitsu Tools in one click.
- **Explicit Proxy / Full-Res Override**: When **Proxy Mode (-p)** is unchecked (default), `jkrender_worker.py` now explicitly sets `nuke.root()["proxy"].setValue(False)` so scripts saved with Proxy enabled still render at full resolution without failing with `You must specify a proxy file name to write to.`.

## 1.21 (JKrender+) — 2026-12-03

- Merged the original `Donation` and `Author` tabs into a **Credit to Jan Kanta (JKrender)** dialog button inside a new **INFO** tab displaying Thomas Thinh Vu's contact links, Binance QR (`donate_qr.png`), and BSC wallet copy field.

## 1.20 (JKrender+) — 2026-12-03

- Added `jkrender_hw.py` for deep OS/hardware control:
  - **Hybrid CPU Affinity & Worker Priority**: Detects Intel P-cores vs E-cores via `GetLogicalProcessorInformationEx` and pins workers to P-cores or dedicated slices.
  - **Staged GPU Ramp-Up & VRAM Safety Headroom**: Launches 2 GPU workers first to measure real per-worker VRAM (including temporal OFX/CUDA contexts) and keeps 15% VRAM headroom to prevent Windows WDDM paging.
  - **WDDM Shared GPU Memory Thrashing Detection & Sticky VRAM Cap**: Detects WDDM spill into System RAM early and holds worker count down for 120 s after a GPU stall instead of respawning after 5 s.
  - **Plugin Thread Clamping & Soft GPU Clear**: Sets `OMP/MKL/OPENBLAS/TBB/NUMEXPR_NUM_THREADS` = worker threads and runs `CLEAR_GPU` (`nuke.clearBlinkCache()` + `memory2.clearUsage()`) between chunks.
  - **Apply Smart Hardware Plan**: Profiles `.nk` node classes (temporal OFX/GPU, UNC paths), P-cores, and free VRAM to set optimal Processes × Threads × Cache × Chunk.
- Fixed `Unknown switch: --use-local-file-cache` on Nuke 13 and older by gating the flag to Nuke ≥ 14.

## 1.11 (JKrender+) — 2026-12-02

- Added **Copy path** button next to `Open folder` and `Delete` (copies shot output folder path; right-click for sequence/frame path).
- Added **OpenRV** button left of **Publish** and **OpenRV executable** setting with auto-detect & browse.
- Added bold **Publish** button right of `Paste Path` & `OpenRV` to send shots directly to **Data Kitsu Tools** shotlist (launches Data Kitsu Tools if not running).
- Added **Color** tab right of `Details` with **sRGB**, **Nuke Default (Rec.709)**, **ACES (ACEScg)**, Exposure EV, `.cube`/`.3dl` LUTs, Bypass toggle, and live mini preview.
- Added **Kitsu Auto-Update** on render completion: `*prep*` updates `Prepare` and `*comp*` updates `Compositing` to `WIP (ĐagLàm💪)` with the shot folder path as comment.

## 1.10 (JKrender+) — 2026-12-02

- Fixed frame range `1-76` turning into `0-76` when submitted via **From Live Nuke** / **Open .nk…**: `WritePickerDialog` now defaults `Slate frame` to off, writes per-job `"slate"` into `job.json`, and `RenderEngine.default_range()` respects per-job `"slate"` and `frame_step`.

## 1.01 (JKrender+) — 2026-12-01

- **100% Portable & Standalone**: Added `jkrender_paths.py`, `run_app.py`, `JKrender+.bat`, and `JKrender+.sh` so all settings, logs, libs, presets, and bridge files live next to `JKrender.py` when writable, and the app launches cleanly without an active Nuke session.
- **3-Tier Live Nuke Hook (`jkrender_live_nuke.py`)**:
  - Tier 1: Local HTTP/JSON bridge inside Nuke GUI (`/ping`, `/active-script`, `/clear-cache`, `/insert-read`, `/save-snapshot`).
  - Tier 2: Zero-install OS process, window title, command line, `recent_files`, and `.autosave` detection.
  - Tier 3: 1-click `~/.nuke/init.py` hook installer/uninstaller with backup.
- **Drag & Drop `.nk` Parser (`jkrender_nk_parser.py`)**: Pure-Python parser for `.nk`/`.nknc`/`.nkind` scripts (`Write`, `Write2`, `DeepWrite`, `WriteGeo`, `WriteTank`, `SmartVector`, nested `Group`s).
- **Worker Flags, Presets & Batch Export (`jkrender_api.py`, `jkrender_ui_plus.py`)**: Added `--nukex`, `--use-local-file-cache`, Proxy Mode (`-p`), Auto-Update Localization, GPU index, Frame Step, Auto-Detect Nuke executables, render presets, `.bat`/`.sh` batch export, CLI copy, Insert Read in DAG, Always on Top, and finished notification popup.
- **Upstream Update Isolation**: Disabled auto-updates from `JanKanta/JKrender` by default so JKrender+ is never overwritten.

## 1.0.45 — 2026-11-30

- **Manuals have a tab of their own:** a button with an icon for each language opens its manual (the PDF next to JKrender, or the one on GitHub).
- **Donation:** PayPal and Revolut side by side, each with a QR code to scan with a phone.
- **Author:** the author's photo, website, LinkedIn and GitHub, and why JKrender exists.
- **macOS:** the Mac does not go to sleep while JKrender renders, and App Nap no longer slows a render when the JKrender window is hidden or not in front.
- **Delete after a Stop:** the frame bar redraws at once instead of keeping the colours of the deleted frames.
- **The manual in six languages is up to date**, with new pictures.

## 1.0.32 — 2026-11-27

- **Movies are checked frame by frame:** black, one-colour and frozen frames (the same as the one before) are found by frame number and shown as errors, as in a sequence. A slow shot with grain is not taken for frozen.
- **The pixel check looks at RGB only.** The other layers of a multi-layer EXR, AOVs and utility passes, are yours: a depth of inf or SmartVector layers that change from frame to frame are no longer reported. A render of utility layers alone shows "no RGB", not an error. Missing frames are not read, and frames with the same problem make one line in the Log.
- **A Write that cannot write fails the frame with Nuke's own error** (no channels to write, a locked file), instead of counting as rendered with nothing on disk.
- **AMD and Intel Arc graphics cards:** the GPU and VRAM tiles and the VRAM rules work with them too (Windows; AMD on Linux).
- **Intel CPUs with efficiency cores:** Windows' Efficiency mode is turned off for the Nuke processes, so a render is not moved onto the slow cores when JKrender is in the background.
- **Settings › Clear Nuke cache without asking**, and **Check for updates** right above Reset to defaults. What's new shows only what is new.
- **Workers is easier to read:** no time axis, and the empty time between two renders is cut out.
- **A pipeline's environment variables** (project, shot, task) go with each render once their name prefix is in settings.json: `"pass_env": ["STUDIO_"]`. Every render already gets the NUKE_PATH, PYTHONPATH and OCIO of the Nuke that sent it; keys, tokens and passwords never go into a job.
- **Writes sent together from Nuke come in picked together:** one click on Render starts them all.
- **Smaller log folder:** the script copies of renders that are not open are packed (.gz, about a fifth of the size) and unpacked when they render again.
- **The manual in six languages is up to date**, with new pictures; the README has a link to the promo video.
- **Fixes:** JKrender and Nuke talk on ports below Windows' reserved ranges; a new render no longer jumps to another process number; a blocked ffprobe no longer marks a movie broken; the first-start ffmpeg download tries a flaky server again; the disk warning names the disk on macOS and Linux.

After updating, restart Nuke once: the port JKrender and Nuke talk on has changed.

## 1.0.1 — 2026-11-23

- Settings > General > **Check for updates**: asks GitHub at once for the newest release. A newer one opens the update window (What's new, Update, Later), also one you said not to show again; otherwise it says "JKrender 1.0.1 is the newest", or that GitHub could not be reached, with the time. `test_update` checks all three.

## 1.0.0 — 2026-11-23

JKrender 1.0: what it does, in short.

- **Renders one Nuke render in several Nuke processes on one PC.** Each process opens the script once and renders chunk after chunk; chunks shrink towards the end so every process finishes together. Up to three renders run side by side and share one budget of processes; a movie (MOV, MP4, MXF) gets a process of its own with every thread. About 1.3–5× faster than a single Nuke: light comps about 1–1.3×, heavy comps about 2–5×, depending on the script and the computer.
- **Test this script** tries processes × threads × cache (and the Reload Nuke rules) on frames from the whole shot, in two rounds, and tells the fastest setup and what each would cost on the whole shot.
- **Keeps the PC from running out of memory.** Reload Nuke at, held for Reload Nuke after, reloads the process holding the most after its frame or chunk; Kill at closes one at once; a full graphics card that stalls the processes closes one; the 1.3 rule reloads a process that keeps memory it no longer needs while a place waits. Places come back one at a time once there is room.
- **Checks every frame.** When a render ends: missing, empty, cut-off, unreadable and suspiciously small files; then the pixels in the background: black, empty and one-colour frames, NaN and inf, frames the same as another, a slate with nothing on it, a different size, channels, bit depth or compression. Movies against the Write: codec, profile, fps, resolution, timecode, frame count. A red or green card, a sound when it ends.
- **Survives what goes wrong.** A frame that fails is tried again in a fresh Nuke, up to three times, and only that frame is given up; a Nuke that crashes loses only its half-written frame; JKrender going down brings its renders back the next time it opens; a render where nothing comes out stops by itself.
- **Works with any pipeline's render hooks** as one Nuke does: afterRender once when every frame is on disk, beforeRender once in each process, the frame hooks on every frame; Workers and the Log show when they ran and how long they took.
- **Shows what happens:** the frame map, an Output panel with a zoomable preview (an EXR on its format or its bbox), a frame player and a movie player; Workers, a timeline of every process with its chunks and hooks; System, the load of the PC and of each process; a Log that also says when the disk holds the render up; a log folder and a report of every render.
- **Tells you when a new version is out** and installs it on a click: at start a window with What's new, Update and Later.
- **Runs on** Windows, macOS and Linux, with Nuke 16 and later in Nuke's own Python and with Nuke 13–15 in a Python of your own; Nuke Non-commercial and Indie too. numpy, OpenEXR and ffmpeg are offered at the first start; it renders without them.

Changes in 1.0.0 itself:
- **Updates on a click.** Every time the JKrender window opens it asks GitHub, in the background, for the newest release; when that is newer, a window says so with **What's new** (the release notes), **Update** and **Later**, and **Don't show this again** for that version. Update downloads the release's zip and unpacks it over the JKrender folder: lib, log and settings stay, the replaced files go to `update_backup/<the version before>` first, and a file that cannot be written puts the old ones back. It does not run while a render runs, refuses a broken zip or one of another version, and leaves a git clone alone (git pull updates that). Then close the window and restart Nuke. Offline or behind a firewall nothing shows; `JKRENDER_NO_UPDATE=1` turns it off. `test_update` checks it against a local stand-in for GitHub.
- The README brought up to date: the speed measured on a heavy comp, Nuke 13–15, macOS and Linux, render hooks, retries per frame, the tests' time.
- The manual rewritten in all six languages for everything since 0.99.56: render hooks, retries per frame, Reload Nuke after, the 1.3 rule, Show render hooks in Workers, the System columns Script and File, the EXR preview on its format, Go on after Stop, the disk warning, the cut-out gaps in Workers, Nuke 13–15, Non-commercial; new screenshots. It is 23 pages now: System, Settings, the State texts and the render hooks have a page of their own.
- The Czech manual is `docs/JKrender_manual_cz.pdf` now, named like the others (it was `JKrender_navod.pdf`).
- Settings: the note under Reload Nuke at reads "Held at this for Reload Nuke after".

