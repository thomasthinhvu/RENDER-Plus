# RENDER+

[English](README.md) | **Tiếng Việt**

**Trình render đa tiến trình portable tốc độ cao, tối ưu phần cứng, đồng bộ Kitsu & render farm đa nền tảng cho Foundry Nuke 12–18.**  
Phát triển nâng cấp từ **RENDER+ (v1.0.45)** với kiến trúc portable 100%, chạy độc lập (Standalone) hỗ trợ kéo thả `.nk`, hook 3 tầng với Nuke đang mở, Hardware Turbo Boost, Smart Local Cache và Render Farm 2.0.

![Giao diện RENDER+](docs/screenshot.png)

**Version 3.00** (RENDER+ Rust + Tauri v2 · Nền tảng JKrender 1.0.45) · Nuke 12+ · Windows · macOS · Linux

## Tính năng mới trên RENDER+

- **Portable 100% & Chạy độc lập (Standalone)**: Toàn bộ `settings/`, `log/`, `lib/` và `live_bridge/` được lưu ngay cạnh `TRender.py` (chỉ fallback về `~/.nuke/TRender` nếu thư mục bị khóa chỉ đọc). Mở trực tiếp qua `RENDER+.bat` (Windows), `./RENDER+.sh` (macOS/Linux) hoặc `python run_app.py` mà không cần mở Nuke trước.
- **Render on Farm & Slave Service chạy ngầm (`trender_slave.py`, `trender_farm.py`)**:
  - Nút **Render on Farm** riêng biệt cạnh `Render | Pause | Stop`, nút **Scan LAN** tự quét tìm các máy Windows / macOS / Linux đang chạy Slave hoặc `RENDER+` GUI, và công tắc **Built-in Slave**.
  - Nút **Install Slave** ở góc tab `Farm` cho phép cài Service chạy ngầm khi khởi động máy hoặc đóng gói **Portable Slave Installer (.zip)** gửi sang các máy phụ.
  - Máy Slave tải `snapshot.nk` từ Master, render ra thư mục temp cục bộ của Slave (`farm_write_override`) rồi upload từng frame hoàn thiện về đúng đường dẫn Write trên máy Master.
- **Kéo thả `.nk` / `.nknc` / `.nkind`**: Kéo thả file script Nuke thẳng vào cửa sổ (hoặc dùng **Open .nk…** / **Paste Path**) để quét các node `Write`, `Write2`, `DeepWrite`, `WriteGeo`, `WriteTank`, `SmartVector` (kể cả nằm trong `Group` lồng nhau) mà không cần mở Nuke GUI.
- **Hook 3 tầng với Nuke đang mở (From Live Nuke)**:
  - **Tầng 1 (Live Bridge)**: HTTP/JSON bridge chạy ngầm trong Nuke GUI đọc trực tiếp Write nodes (kể cả script chưa save), xóa cache Nuke và chèn ngược node `Read` vào DAG sau khi render xong.
  - **Tầng 2 (Zero-Install OS Detect)**: Tự động phát hiện các cửa sổ Nuke GUI đang chạy qua process, tiêu đề cửa sổ, command line, `~/.nuke/recent_files` và ưu tiên `.nk.autosave` mới hơn — hoạt động ngay cả khi chưa cài plugin vào Nuke.
  - **Tầng 3 (1-Click Hook Installer)**: Cài hoặc gỡ `nuke.pluginAddPath(...)` trong `~/.nuke/init.py` (tự động tạo file backup) chỉ với 1 click trong **Settings → Nuke & Live Hook**.
- **Cờ Render & Tiện ích mở rộng**: `--nukex`, `--use-local-file-cache` (mặc định bật), Proxy Mode (`-p`), Auto-Update Localization, chọn GPU Index (`--gpu N`), Frame Step (`x2`, `x5`…), tự động dò bản Nuke (Nuke 13–18) và tự tạo thư mục output nếu thiếu.
- **Presets, Xuất Batch & Thông báo**: Lưu/tải Render Presets (`settings/presets.json`), copy lệnh CLI, xuất script `.bat` / `.sh` chạy độc lập, chế độ **Always on Top**, và **Popup thông báo hoàn thành** kèm nút **Insert Read in Nuke** & **Open Output Folder**.

## Tính năng cốt lõi từ RENDER+ (Giữ nguyên)

- ⚡ **Render đa tiến trình chia chunk động**: Chia nhỏ dải frame cho nhiều tiến trình Nuke chạy song song (nhanh hơn `1.3–5×`), tự thu nhỏ chunk ở cuối để các worker xong cùng lúc.
- 🧪 **Test this script…**: Benchmark các tổ hợp Processes × Threads × Cache để tìm cấu hình nhanh nhất trên máy của bạn.
- ✅ **Kiểm tra Frame & Pixel**: Phát hiện frame thiếu, rỗng, lỗi file, NaN/inf, đen hoàn toàn, đồng màu hoặc trùng lặp trên EXR/PNG/JPEG/TIFF/DPX, kiểm tra video bằng `ffmpeg`/`ffprobe` và xem trước có zoom.
- 🛡️ **Bảo vệ RAM & VRAM**: Giám sát RAM/VRAM từng tiến trình (NVIDIA, AMD, Intel Arc, Apple Silicon), tự reload tiến trình rò rỉ bộ nhớ, tránh tràn RAM/VRAM.
- 🔌 **Hỗ trợ Render Hooks**: Chạy `beforeRender`, `afterRender` và per-frame hooks chuẩn xác như một Nuke duy nhất.

## Cài đặt & Sử dụng

### Cách 1: Chạy Portable độc lập

1. Đặt thư mục `TRender` ở bất kỳ đâu (ổ đĩa bất kỳ, USB hoặc thư mục mạng).
2. Nhấp đúp `RENDER+.bat` (Windows) hoặc chạy `./RENDER+.sh` / `python run_app.py` (macOS/Linux).
3. Kéo thả file `.nk`, bấm **From Live Nuke**, hoặc bấm **Open .nk…**.

### Cách 2: Tích hợp vào Foundry Nuke (Menu & Live Bridge Tầng 1)

- Mở **Settings → Nuke & Live Hook** trong `RENDER+` và bấm **Install Nuke Hook** (1-click), **hoặc** thêm `nuke.pluginAddPath(".../RENDER+")` vào `~/.nuke/init.py`.
- Trong Nuke: **RENDER+ → Render Selected Write(s)** (`Ctrl+Alt+R`) hoặc **Open RENDER+ Standalone** (`Alt+Shift+R`).

## Changelog

## My Modification update

- [26-12-27]
  - **Version 3.50:** Tích hợp **PersonalAgent** qua HTTP bridge nội bộ có xác thực (`rust/src/net/agent_bridge.rs`, `127.0.0.1:0` ephemeral, kiểm tra `X-Agent-Token` constant-time, tự dọn rác `instances.json`, `POST /api/instances/register` & `/unregister`, 12 tool phân tầng T0/T1/T2, cấm `exec`/`shell`, mặc định `dry_run=true` + chống lệch `state_hash` 409 + backup `queue.json.bak`, async `submit -> job_id -> status/cancel/log_tail`) cùng Drop-in Plugin hot-reload (`~/.personal-agent/plugins/jkrender/`); gia cố 6 điểm nghẽn/chồng lệnh (file tạm UUID duy nhất trong `atomic_write_string`, `Semaphore(16)` + timeout `3s` + `spawn_blocking` trong `farm.rs`, `JobRunGuard` chống chạy chồng 1 job, nhả `jobs.lock()` trước khi ghi đĩa, `vram_wait` emit 1 lần, CPU-only fallback 1 lần duy nhất khi CUDA OOM); bổ sung **Stop/Remove kill ngay process tree** (`stop_and_kill_jobs`), **Fast Live Nuke** song song (`JoinSet` + `sysinfo`), **Auto Adaptive VRAM Guard & Light-Script Fast-Path**, **tự chọn đúng phiên bản Nuke từng job** từ header `.nk` (tương thích ngược bản cao hơn gần nhất & sửa đọc `settings.nuke_executables`), **sửa triệt để `.mov` 1 chunk + kiểm tra `Done` chặt**, **Heavy `.mov` 30s GPU Concurrency Guard** (`serialize_single` 1 shot/lần), **Batch Shots đặt tên theo `.nk` + dropdown Version**, đổi nút **`Publish` → `Send To Data`**, gom warning `Localised file` thành 1 dòng và tô màu log (`Local Cache HIT` xanh green trừ đường dẫn, warning vàng, lỗi đỏ).
- [26-12-25]
  - **Version 3.42:** Lưu phiên đăng nhập Kitsu vĩnh viễn vào `settings/kitsu_auth.json` (tách riêng khỏi `settings.json` để sửa Settings không làm mất token), tự động gia hạn JWT (`/auth/refresh-token`) và đăng nhập lại ngầm khi mở app, thêm nút **Sign Out** (`kitsu_logout`) trong cửa sổ Kitsu.
  - **Version 3.41:** Sửa lỗi render file `.mov`/video trong scheduler Rust (`is_movie()` gom 1 chunk `C01`, chạy 1 worker duy nhất tự tăng luồng CPU/RAM và gửi lệnh `RANGE` thay vì `RENDER` từng frame lẻ giúp file `.mov` đọc chuẩn và nhanh hơn); thêm danh sách nhiều đường dẫn Nuke (nút `+`, chọn đúng `.exe`/`.app`/binary theo OS) trong **Settings → Nuke & Live Hook** và tự khớp phiên bản khi bấm **From Live Nuke**.
  - **Version 3.40:** Thêm **Compact Mode ↔ Full Mode** (nút mũi tên chéo 2 đầu, thu gọn `640px`), dải **CPU threads** 1 hàng rõ nét, thanh kéo chỉnh độ cao khung **Log** thay cho bảng Frames trong bản Compact, tab **Settings** hình bánh răng cạnh `Farm`, và tab **Theme · HyperGlass (`#hg`)** chuẩn `HG_DEFAULT [52, 50, 67, 62, 50]` (`Frost`/`Tint`/`Refraction`/`Saturation`/`Surface`, `Flat Maximized`, `Freeze Behind`); đổi màu icon app sang `#cf1b1b`; tối ưu **Binary IPC**, LRU cache `PlanarRgb`/`CubeLut`, bảng tra LUT 1D + `rayon` song song, `lto = "fat"` + `panic = "abort"`; thêm GitHub Actions build release 3 nền tảng Windows/macOS/Linux.
- [26-12-16]
  - **Version 3.30:** Nâng cấp **Hyper-Engine 4.0** chuyển shot tức thì không bị dừng (`check_frames`/`check_pixels` chạy ngầm background để `auto_next` sang shot kế trong `< 50 ms`, Lookahead Pre-Localize sẵn cache cho shot kế, hỗ trợ lệnh `LOAD` giữ ấm Nuke 12–18 trên cả 3 hệ Win/macOS/Linux); sửa cờ `--gpu <index>` + tự ép bật `useGPUIfAvailable` cho toàn bộ node GPU + khóa luồng plugin (`OMP/MKL/TBB/OPENBLAS_NUM_THREADS`); và sửa lỗi `OpticalFlares` không tìm thấy license (`OPTICAL_FLARES_LICENSE_PATH` + `cwd` về thư mục Nuke).
  - **Version 3.21:** Bổ sung **Farm 3.0 thuần Rust** (UDP `:8791` beacon, Built-in Slave `:8792` kèm chế độ **Idle-Only** tự nhường máy khi có người dùng, chia chunk theo trọng số **Weighted Dynamic Chunking**, cài **Install Slave Service** 1-click, và **Mobile Web Monitor** `:8788` theo dõi trên điện thoại); thêm xem kênh **RGB / R / G / B / Alpha / Luma**, kéo thanh **A/B Wipe**, Pre-Localize đa luồng (`rayon`), và bảng lệnh nhanh **`Ctrl+K` Command Palette**.
  - **Version 3.20:** Bổ sung **Skip-on-Fail Circuit Breaker** (tự bỏ qua shot lỗi sau 3 frame lỗi liên tiếp để render tiếp shot kế và thêm nút **Retry Failed**); sửa endpoint Kitsu `/settings/task-status`, biến nút `KITSU` góc phải thành nút mở nhanh Login/Project và đổi ô status `*prep*`/`*comp*` sang dropdown lấy trực tiếp từ Kitsu kèm `No Change`; sửa lỗi `.9TRD FRAME` giúp nhảy tiến độ real-time trên Shot Card, 8 ô Summary Tiles, tab `Chunks` (`Done`, `s/frame`) và lọc sạch Log chỉ giữ `Writing ...`; thêm `ResizeObserver` nét HiDPI khi Fullscreen, Output Player mượt với LRU cache 120 frame, kéo chuột trái/phải tua timeline và phím tắt `Space`/`←`/`→`/`Delete`; nối TCP IPC **Publish** đẩy thẳng shot vào Data Kitsu Tools; sửa **Clear**/**Clear Done**, thêm **Paste .nk List…** & **Clear** trong Batch Shots, giữ `Tiếng Việt`/`English` ở Manuals, và thêm sub-tab **Changelog** chuẩn GitHub trong `INFO`.
- [26-12-15]
  - **Version 3.00 (RENDER+ Rust + Tauri v2):** Port sang `#![forbid(unsafe_code)]` Rust + Tauri v2 (`rust/`, `opt-level = 3`, `lto = "thin"`) mang tên **RENDER+**: giữ nguyên toàn bộ 10 tab, nút bấm, dialog, phím tắt (`Ctrl+K`), tích hợp **KITSU DOCKER SSO** + đồng bộ theme trực tiếp từ `shared_theme.json`, tiến trình con chạy ngầm hoàn toàn (`CREATE_NO_WINDOW`), 1-pass copy+hash (`xxh64`/`crc32`/`sha256`) + tự sửa frame EXR cache hỏng, decode OpenEXR + 3D LUT + Pixel QC thuần Rust không cần `numpy`, gom throttle IPC 20 Hz, kèm các file `RENDER+_RUST.bat`, `RUN_RUST_DEV.bat` và `TEST_RUST.bat`.
- [26-12-07]
  - **Version 2.01:** Chuyển nút **OpenRV** sang cạnh `Open folder` với màu cam in đậm giống `Publish`; bọc cụm `Render | Pause | Stop` trong khung viền `RenderControlFrame` (viền cam khi chờ, viền nét đứt màu đỏ chạy xoay vòng khi đang render); sửa lỗi tab **Color / LUT** đổi hệ màu (`sRGB`/`Rec.709`/`ACES`), Exposure, và `.cube`/`.3dl` không áp vào preview (hỗ trợ cả khi chưa có `numpy` / qua FFmpeg) + nút **Install numpy & OpenEXR** mở khóa `Check pixels`; và bổ sung tài liệu hướng dẫn **Tiếng Việt** kèm ảnh minh họa (`docs/JKrender_manual_vi.pdf`) trong tab **Manuals**; đồng thời preload codec gốc (`movReader`/`movWriter`) trước khi mở script và ưu tiên `PATH` của Nuke trong worker để tránh xung đột DLL với plugin OFX (Mocha Pro...); đổi màu đồ thị `Disk / network` sang cam vàng giống `VRAM`; và sửa lỗi Smart Local Cache nhận đúng `localCachePath` của phiên bản Nuke đang render cùng dải frame của từng Read node; đồng thời chống comment trùng lên Kitsu khi render lại cùng một version (`jkrender_kitsu.py`).
- [26-12-05]
  - **Version 2.00 (Pro):** Nâng cấp toàn diện với **Queue Pro & Pre-Flight Validator** (`jkrender_preflight.py`, `Select All/Done`, `Clear Done`, đảo thứ tự `←/→`, phụ thuộc `Wait for Shot`, hẹn giờ `Start at`, tự `Sleep/Shutdown` khi xong hết queue); **Visual QC & Auto-Review** (`jkrender_qc.py` bắt lỗi `NaN/Inf`/`black_flash`/`flicker`, xuất MP4 Review có burn-in + tự upload preview lên Kitsu, so sánh **A/B Wipe** trực tiếp); **Mini Render Farm 3 hệ Win/Mac/Linux** (`jkrender_farm.py` + `jkrender_node.py`, tab **Farm**, ánh xạ đường dẫn đa hệ trong RAM); và **Remote Monitor & Analytics** (`jkrender_notify.py` Telegram/Discord + Web Monitor `:8788` trên điện thoại, `jkrender_analytics.py` SQLite ghi nhớ cấu hình render nhanh nhất).
- [26-12-03]
  - **Version 1.22:** Tô đậm chữ **From Live Nuke** nổi bật; thêm **Split-Privilege Elevated Turbo Helper** (`jkrender_turbo_helper.py` + nút cài **Silent Admin Helper** 1-click giúp giao diện RENDER+, Nuke worker, Drag & Drop và Live Nuke giữ nguyên ổ mạng `W:/`, `Y:/`, còn nâng GPU 600 W chạy ở helper Admin riêng với 0 lần hỏi UAC) + fallback UNC cho Live Nuke; thêm **Hardware Turbo Boost** (`jkrender_turbo.py` — nâng GPU Power Limit mặc định **600 W** khi render kèm bảo vệ quá nhiệt **83 °C** và tự trả về mặc định khi nghỉ, bật gói nguồn Windows **Ultimate Performance**, 1 ms timer resolution, hỗ trợ profile MSI Afterburner và chế độ `all_turbo` tận dụng toàn bộ luồng P+E); thêm **Smart Nuke Local Cache** (`jkrender_local_cache.py` — chỉ ánh xạ các Read node từ ổ mạng/UNC/mount NFS-SMB về `localCachePath`, pre-localize song song khi bật `Auto-Update Localization`, giữ nguyên Read node trên SSD local, và bổ sung khai báo **Local Cache (Win / macOS / Linux)** + **Network Mounts** cho render farm 3 hệ); hỗ trợ đầy đủ **Nuke 12 (Python 2.7)** cho cả worker và tích hợp Nuke GUI; và sửa lỗi tắt **Proxy Mode (-p)** để ép `Root.proxy = False` trong worker, giúp script lưu ở chế độ Proxy vẫn render bản Full bình thường mà không bị lỗi `You must specify a proxy file name to write to.`; mặc định bật **tự động render nối tiếp queue** (`auto_next`) và chỉ hiện popup khi xong toàn bộ queue; đồng thời thêm **checkbox chọn nhiều shot** (`Shift/Ctrl+Click`) trên thẻ render để bấm **Publish (N)** gửi hàng loạt sang Data Kitsu Tools.
  - **Version 1.21:** Gộp 2 tab `Donation` và `Author` gốc thành 1 nút **Credit to Jan Kanta (JKrender)** nằm trong tab **INFO** mới, hiển thị thông tin liên hệ của Thomas Thinh Vu, mã QR Binance và địa chỉ ví BSC.
  - **Version 1.20:** Bổ sung engine tối ưu phần cứng sâu & chống treo tràn VRAM (`jkrender_hw.py`): **Staged GPU Ramp-Up** (đo VRAM thực tế trước khi mở thêm worker), giám sát **WDDM Shared GPU Memory** phát hiện tràn VRAM sớm, **Sticky VRAM Cap** (chống vòng lặp kill → mở lại gây treo), ghim **Hybrid CPU P-Core Affinity & Worker Priority**, khóa số luồng plugin OFX/AI (`OMP/MKL/TBB_NUM_THREADS`), dọn nhẹ GPU/Blink cache giữa các chunk (`CLEAR_GPU`), nút **Apply Smart Hardware Plan**, và sửa lỗi truyền `--use-local-file-cache` trên Nuke 13 trở xuống.
- [26-12-02]
  - **Version 1.11:** Thêm nút **Copy path** (cạnh `Open folder` và `Delete` để copy thư mục chứa shot), nút **OpenRV** + cấu hình đường dẫn trong Settings, nút **Publish** (chữ **Bold**) đẩy shot trực tiếp sang shotlist của **Data Kitsu Tools** (`Kitsu-Data-tools2.0`), tab **Color** (bên phải `Details`) hỗ trợ **sRGB**, **Nuke Default (Rec.709)**, **ACES**, Exposure EV, LUT `.cube`/`.3dl` & khung live preview, và tự động cập nhật Kitsu khi render xong (`*prep*` → `Prepare` / `WIP (ĐagLàm💪)`, `*comp*` → `Compositing` / `WIP (ĐagLàm💪)` kèm comment path).
  - **Version 1.10:** Sửa lỗi khi lấy Write node từ **From Live Nuke** / **Open .nk…** chọn dải frame `1-76` nhưng bị render thành `0-76` do mặc định `slate` toàn cục; hộp thoại `WritePickerDialog` nay mặc định tắt `Slate frame`, lưu cờ `slate` theo từng job trong `job.json`, và `RenderEngine.default_range()` ưu tiên cờ `slate` của job cùng `frame_step`.
- [26-12-01]
  - **Version 1.03:** Bổ sung nút **Clear** ngay cạnh **Paste Path** trong `RENDER+` (`_on_clear_all_tasks`) để xóa nhanh toàn bộ danh sách task render.
  - **Version 1.02:** Bổ sung cơ chế fallback `_exr_preview_ffmpeg` và tự tìm FFmpeg đóng gói trong KPM ở `RENDER+.py` để xem trước ảnh EXR ở tab Output mà không cần cài `numpy` hay `OpenEXR`.
  - **Version 1.01:** Nâng cấp RENDER+ (v1.0.45) thành **RENDER+** — kiến trúc portable 100% (`jkrender_paths.py`, `run_app.py`, `RENDER+.bat`/`.sh`), chế độ Standalone với kéo thả & parser `.nk`/`.nknc`/`.nkind` (`jkrender_nk_parser.py`), Hook 3 tầng với Nuke đang mở (`jkrender_live_nuke.py` gồm HTTP bridge, nhận diện OS/autosave không cần cài plugin, và cài `~/.nuke/init.py` 1-click), bổ sung cờ worker (`--nukex`, `--use-local-file-cache`, `-p`, localization, GPU index, frame step), presets & xuất batch `.bat`/`.sh` (`jkrender_api.py`), chèn node `Read` vào DAG, popup hoàn thành và chế độ `always_on_top`.

## Giấy phép

Dự án này được phát hành theo giấy phép [MIT License](LICENSE).
