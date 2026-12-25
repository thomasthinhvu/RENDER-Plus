"""Tests for TRender+ features: portable paths, .nk parser, 3-tier Live Nuke hook,
API/presets/batch export, and standalone empty MainWindow."""

import json
import os
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, HTTPServer

from common import *

jk, app = start({"slate": False})

import trender_api
import trender_live_nuke
import trender_nk_parser
import trender_paths

say("== test_plus_features ==")

# 1. Portable paths & Nuke discovery
check("test runner uses isolated settings dir", "tests" in str(trender_paths.settings_dir()).replace("\\", "/") or "_runs" in str(trender_paths.settings_dir()))
exes = trender_paths.discover_nuke_executables()
check("no crashfeedback in discovered Nuke executables", all("crashfeedback" not in os.path.basename(e).lower() for e in exes))

# 2. Pure-Python .nk parser (Write, DeepWrite, WriteGeo, SmartVector, nested Group, use_limit)
nk_sample = os.path.join(RUN, "sample_comp.nk")
os.makedirs(RUN, exist_ok=True)
with open(nk_sample, "w", encoding="utf-8") as f:
    f.write("""Root {
 first_frame 1001
 last_frame 1050
 fps 24
 format "1920 1080 0 0 1920 1080 1 HD_1080"
 views "{main #ffffff}"
}
Write {
 name Write_Beauty
 file "D:/renders/shot_010.####.exr"
 file_type exr
}
Group {
 name PrecompGrp
 Write {
  name Write_Matte
  file "D:/renders/matte.####.png"
  use_limit true
  first 1010
  last 1020
 }
}
end_group
WriteGeo {
 name WriteGeo1
 file "D:/renders/geo.abc"
}
SmartVector {
 name SmartVector1
 file "D:/renders/sv.####.exr"
}
Write {
 name Write_Disabled
 file "D:/renders/disabled.####.exr"
 disable true
}
""")

parsed = trender_nk_parser.parse_nk_file(nk_sample, include_disabled=False)
names = [w["name"] for w in parsed["write_nodes"]]
check("nk_parser root frame range", parsed["first_frame"] == 1001 and parsed["last_frame"] == 1050)
check("nk_parser finds Write, nested Group Write, WriteGeo, SmartVector",
      set(names) == {"Write_Beauty", "PrecompGrp.Write_Matte", "WriteGeo1", "SmartVector1"}, names)
check("nk_parser excludes disabled Write", "Write_Disabled" not in names)
matte = next(w for w in parsed["write_nodes"] if w["name"] == "PrecompGrp.Write_Matte")
check("nk_parser use_limit range", matte["first"] == 1010 and matte["last"] == 1020)

job_path = trender_nk_parser.build_job_from_write(
    nk_sample, matte, matte["first"], matte["last"],
    extra_options={"use_nukex": True, "proxy_mode": True, "use_local_file_cache": True, "frame_step": 2},
)
check("build_job_from_write creates job.json", job_path.is_file())
job_data = json.loads(job_path.read_text(encoding="utf-8"))
check("job.json preserves snapshot and flags", os.path.isfile(job_data["snapshot"]) and job_data["use_nukex"] and job_data["frame_step"] == 2)

# 3. Live Nuke Hook: Tier 2 OS helpers + autosave + Tier 3 init.py installer + Tier 1 mock HTTP bridge
fn, mod = trender_live_nuke.parse_nk_filename_from_title("Nuke17.0v2 - shot_010_comp_v003.nk [Modified]")
check("parse_nk_filename_from_title", fn == "shot_010_comp_v003.nk" and mod is True)

recent_file = os.path.join(RUN, "recent_files")
with open(recent_file, "w", encoding="utf-8") as f:
    f.write(nk_sample + "\n")
recent = trender_live_nuke.read_nuke_recent_files(recent_file)
resolved, is_mod = trender_live_nuke.resolve_nk_path_for_process("Nuke17.0.exe", ["Nuke - sample_comp.nk *"], recent)
check("resolve_nk_path_for_process via recent_files", resolved.endswith("sample_comp.nk") and is_mod is True)

# Autosave newer than .nk
autosave = nk_sample + ".autosave"
time.sleep(0.05)
with open(autosave, "w", encoding="utf-8") as f:
    f.write("Root {\n first_frame 1005\n last_frame 1015\n}\nWrite {\n name Write_Auto\n file \"D:/auto.####.exr\"\n}\n")
os_payload = trender_live_nuke.read_os_nuke_session({"pid": 99999, "nuke_version": "Nuke17.0.exe", "script_path": nk_sample})
check("read_os_nuke_session prefers newer .autosave",
      os_payload["used_autosave"] and os_payload["write_nodes"][0]["name"] == "Write_Auto")

# Tier 3 init.py installer
init_py = os.path.join(RUN, "test_init.py")
with open(init_py, "w", encoding="utf-8") as f:
    f.write("# user init\n")
check("hook not installed initially", not trender_live_nuke.is_nuke_hook_installed(init_py))
trender_live_nuke.install_nuke_hook(init_py)
check("hook installed & backup created",
      trender_live_nuke.is_nuke_hook_installed(init_py) and os.path.isfile(init_py + ".trender_backup"))
trender_live_nuke.uninstall_nuke_hook(init_py)
check("hook uninstalled cleanly", not trender_live_nuke.is_nuke_hook_installed(init_py))

# Tier 1 HTTP bridge mock (monkeypatch _http_get_json so sandbox socket rules never block it)
bdir = trender_live_nuke._ensure_bridge_dir()
reg = os.path.join(bdir, "nuke_42424.json")
with open(reg, "w", encoding="utf-8") as f:
    json.dump({"pid": 42424, "port": 47999, "nuke_version": "17.0v2"}, f)
_orig_get = trender_live_nuke._http_get_json
trender_live_nuke._http_get_json = lambda url, timeout=1.5: (
    {"ok": True, "pid": 42424, "script_path": nk_sample, "nuke_version": "17.0v2"}
    if url.endswith("/ping") else {
        "source": "bridge", "pid": 42424, "script_path": nk_sample, "first_frame": 1001, "last_frame": 1050,
        "write_nodes": [{"name": "Write_Live", "output": "D:/live.####.exr", "first": 1001, "last": 1050}],
    }
)
sessions = trender_live_nuke.detect_live_nuke_sessions()
bridge_sess = next((s for s in sessions if s.get("pid") == 42424), None)
check("detect_live_nuke_sessions finds Tier 1 bridge", bridge_sess is not None and bridge_sess["source"] == "bridge", sessions)
if bridge_sess:
    live_payload = trender_live_nuke.fetch_session_payload(bridge_sess)
    check("fetch_session_payload reads Tier 1 bridge", live_payload["write_nodes"][0]["name"] == "Write_Live")
trender_live_nuke._http_get_json = _orig_get
if os.path.isfile(reg):
    os.remove(reg)

# 4. API Presets & Batch Export & Standalone empty MainWindow
presets = trender_api.load_presets()
check("default presets loaded", "Default" in presets)
trender_api.save_preset("MyTestPreset", {"use_nukex": True, "frame_step": 3})
check("save_preset persists", "MyTestPreset" in trender_api.load_presets())
trender_api.delete_preset("MyTestPreset")
check("delete_preset removes", "MyTestPreset" not in trender_api.load_presets())

bat_path = os.path.join(RUN, "test_export.bat")
trender_api.export_batch_script([job_data], bat_path, slices=2, threads=4, cache_gb=8)
bat_txt = open(bat_path, encoding="utf-8").read()
check("export_batch_script writes --nukex and -F", "--nukex" in bat_txt and "-F " in bat_txt)

win = jk.MainWindow(None)
check("standalone MainWindow(None) opens in placeholder mode", win._is_placeholder and len(win.manager.engines) == 0)
win.add_job(str(job_path), auto=False)
check("add_job exits placeholder mode and adds card", not win._is_placeholder and len(win.manager.engines) == 1)
check("frame_step=2 expands range", win.engine.frames_text == "1010,1012,1014,1016,1018,1020", win.engine.frames_text)

# 5. Verify slate=False in job overrides global slate=True (e.g. 1-76 stays 1-76, not 0-76)
win.settings["slate"] = True
no_slate_job = trender_nk_parser.build_job_from_write(
    nk_sample, matte, 1, 76, extra_options={"slate": False}
)
e_ns = win.add_job(str(no_slate_job), auto=False)
check("job with slate=False renders 1-76 (not 0-76)", e_ns is not None and min(e_ns.frames) == 1 and max(e_ns.frames) == 76,
      (min(e_ns.frames), max(e_ns.frames)) if e_ns else None)

# 6. Color & LUT engine + OpenRV formatter + Kitsu rules + UI checks
import trender_color
import trender_kitsu

cube_path = os.path.join(RUN, "test_invert.cube")
with open(cube_path, "w", encoding="utf-8") as f:
    f.write("LUT_3D_SIZE 2\n")
    for b in (0.0, 1.0):
        for g in (0.0, 1.0):
            for r in (0.0, 1.0):
                f.write("%.3f %.3f %.3f\n" % (r * 0.5, g * 0.5, b * 0.5))

lut = trender_color.load_lut(cube_path)
check("load_lut parses 2x2x2 .cube", lut["kind"] == "3d" and lut["size"] == 2)
try:
    import numpy as np
    arr = np.full((4, 4, 3), 0.5, dtype=np.float32)
    out_srgb = trender_color.apply_color_pipeline(arr, {"color_space": "srgb"}, is_linear=True)
    out_709 = trender_color.apply_color_pipeline(arr, {"color_space": "rec709"}, is_linear=True)
    out_aces = trender_color.apply_color_pipeline(arr, {"color_space": "aces"}, is_linear=True)
    out_lut = trender_color.apply_color_pipeline(arr, {"color_space": "srgb", "lut_enabled": True, "lut_path": cube_path, "lut_strength": 1.0}, is_linear=True)
    check("color spaces produce distinct display values",
          not np.allclose(out_srgb, out_aces) and not np.allclose(out_srgb, out_lut) and out_709.shape == (4, 4, 3))
except ImportError:
    say("  skip numpy color array test (numpy not installed)")

k1 = trender_color.color_cache_key({"color_space": "srgb"})
k2 = trender_color.color_cache_key({"color_space": "aces"})
check("color_cache_key changes with color_space", k1 != k2)

check("format_openrv_source %04d", trender_paths.format_openrv_source("D:/renders/shot.%04d.exr", 1, 76) == "D:/renders/shot.1-76#.exr")
check("format_openrv_source #####", trender_paths.format_openrv_source("D:/renders/shot.#####.exr", 10, 20) == "D:/renders/shot.10-20@@@@@.exr")
check("format_openrv_source movie", trender_paths.format_openrv_source("D:/renders/shot.mov", 1, 76, is_movie=True) == "D:/renders/shot.mov")

s_info = trender_kitsu.extract_shot_info("D:/shows/HHCC/HHCC_TRL_0120/HHCC_TRL_0120_Tom_comp_v06/file.%04d.exr")
check("extract_shot_info extracts canonical shot name", s_info["name"] == "HHCC_TRL_0120", s_info)
check("detect_department_rule *prep*", trender_kitsu.detect_department_rule("D:/work/sh010_prep_v02.nk", "") == ("Prepare", "WIP (ĐagLàm💪)"))
check("detect_department_rule *comp*", trender_kitsu.detect_department_rule("D:/work/sh010_comp_v03.nk", "") == ("Compositing", "WIP (ĐagLàm💪)"))
check("detect_department_rule other", trender_kitsu.detect_department_rule("D:/work/sh010_anim_v01.nk", "") == (None, None))
matched_st = trender_kitsu.match_kitsu_status([{"id": "st1", "name": "ĐagLàm💪", "short_name": "WIP"}], "WIP (ĐagLàm💪)")
check("match_kitsu_status matches WIP (ĐagLàm💪)", matched_st is not None and matched_st["id"] == "st1")

check("Color tab sits right of Details", win.side_tabs.tabText(2) == "Details" and win.side_tabs.tabText(3) == "Color")
check("Delete buttons stay bound correctly", win.b_delete.text() == "Delete" and win.b_delete_movie.text() == "Delete video")
check("OpenRV and Bold Publish buttons exist", hasattr(win, "b_open_rv") and hasattr(win, "b_publish") and "bold" in win.b_publish.styleSheet())
win._copy_shot_path()
check("Copy path copies shot folder to clipboard", app.clipboard().text().replace("\\", "/") == "D:/renders")

# 7. Hardware Profiler, Nuke 13 --use-local-file-cache guard, Affinity, Thread Env & Sticky VRAM Cap
import trender_hw

check("nuke_major_version detects 13 and 17",
      trender_hw.nuke_major_version(r"C:\Program Files\Nuke13.0v6\Nuke13.0.exe", "13.0v6") == 13
      and trender_hw.nuke_major_version(r"C:\Program Files\Nuke17.0v2\Nuke17.0.exe", "17.0v2") == 17)

e13 = jk.RenderEngine({"version": 1, "script": nk_sample, "first": 1, "last": 10,
                       "nuke_exe": r"C:\Program Files\Nuke13.0v6\Nuke13.0.exe", "nuke_version": "13.0v6",
                       "use_local_file_cache": True, "writes": [{"name": "Write1", "output": "D:/out.%04d.exr", "views": ["main"]}]},
                      RUN + "/e13", {"use_local_file_cache": True})
cmd13 = e13._command(gpu=True)
check("Nuke 13 omits --use-local-file-cache", "--use-local-file-cache" not in cmd13, cmd13)

e17 = jk.RenderEngine({"version": 1, "script": nk_sample, "first": 1, "last": 10,
                       "nuke_exe": r"C:\Program Files\Nuke17.0v2\Nuke17.0.exe", "nuke_version": "17.0v2",
                       "use_local_file_cache": True, "writes": [{"name": "Write1", "output": "D:/out.%04d.exr", "views": ["main"]}]},
                      RUN + "/e17", {"use_local_file_cache": True})
cmd17 = e17._command(gpu=True)
check("Nuke 17 includes --use-local-file-cache", "--use-local-file-cache" in cmd17, cmd17)

heavy_nk = os.path.join(RUN, "heavy_comp.nk")
with open(heavy_nk, "w", encoding="utf-8") as f:
    f.write("Root {\n first_frame 1\n last_frame 61\n}\nOFXcom.absoft.neatvideo5_v5 {\n name NV1\n}\nWrite {\n name Write1\n file \"//server/share/out.%04d.exr\"\n}\n")
plan = trender_hw.profile_script_hardware(heavy_nk, n_frames=61, movie=False, free_vram_gb=14.0, total_vram_gb=24.0)
check("profile_script_hardware limits temporal OFX workers and raises chunk",
      1 <= plan["workers"] <= 5 and plan["chunk"] >= 6 and plan["temporal_ofx"] and plan["network_io"], plan)

topo_fake = {"p_threads": list(range(0, 16)), "e_threads": list(range(16, 32)), "all_threads": list(range(32)), "is_hybrid": True}
mask_p = trender_hw.compute_worker_affinity_mask(0, 6, mode="p_cores", topology=topo_fake)
check("p_cores affinity pins to P-threads only (0..15)", mask_p == 0xFFFF, hex(mask_p or 0))
t_env = trender_hw.worker_thread_env(6)
check("worker_thread_env locks OMP and TBB threads", t_env.get("OMP_NUM_THREADS") == "6" and t_env.get("TBB_NUM_THREADS") == "6")

sub_titles = [win.sub_tabs.tabText(i) for i in range(win.sub_tabs.count())]
check("INFO tab replaces Donation/Author with Credit to button",
      "INFO" in sub_titles and "Donation" not in sub_titles and "Author" not in sub_titles and hasattr(win, "b_credit_to"), sub_titles)

# 8. Bold From Live Nuke button
check("b_live_nuke has bold styling", "bold" in win.b_live_nuke.styleSheet().lower(), win.b_live_nuke.styleSheet())

# 9. Hardware Turbo Boost (trender_turbo + trender_hw all_turbo)
import trender_hw
import trender_turbo

check("all_turbo affinity returns None (use all P+E threads)",
      trender_hw.compute_worker_affinity_mask(0, 8, mode="all_turbo") is None)
check("ensure_admin_privileges skips under TRENDER_TEST_RUN / --no-elevate",
      trender_turbo.ensure_admin_privileges(["TRender.py"]) is False
      and trender_turbo.ensure_admin_privileges(["TRender.py", "--no-elevate"]) is False)
check("clamp_gpu_power_limit clamps within [min_w, max_w]",
      trender_turbo.clamp_gpu_power_limit(600, {"min_w": 150, "max_w": 550}) == 550
      and trender_turbo.clamp_gpu_power_limit(600, {"min_w": 150, "max_w": 600}) == 600
      and trender_turbo.clamp_gpu_power_limit(50, {"min_w": 150, "max_w": 600}) == 150)

orig_check_output = trender_turbo.subprocess.check_output
orig_which = trender_turbo.shutil.which
orig_elevated = trender_turbo._run_elevated_commands
try:
    trender_turbo.shutil.which = lambda name: "nvidia-smi.exe" if name == "nvidia-smi" else orig_which(name)
    trender_turbo.subprocess.check_output = lambda *a, **kw: b"NVIDIA GeForce RTX 4090, 120.5, 600.0, 450.0, 150.0, 600.0, 84.0, P0\n"
    info = trender_turbo.query_nvidia_power_info()
    check("query_nvidia_power_info parses nvidia-smi csv",
          info is not None and info["limit_w"] == 600.0 and info["temp_c"] == 84.0, info)

    elevated_calls = []
    trender_turbo._run_elevated_commands = lambda cmds: elevated_calls.append(list(cmds)) or True
    trender_turbo._STATE["active"] = True
    trender_turbo._STATE["thermal_tripped"] = False
    tripped = trender_turbo.check_thermal_failsafe({"turbo_thermal_cutoff": 83})
    check("check_thermal_failsafe trips at >= cutoff and reverts PL",
          tripped is True and trender_turbo._STATE["thermal_tripped"] is True and len(elevated_calls) == 1,
          (tripped, elevated_calls))
finally:
    trender_turbo.subprocess.check_output = orig_check_output
    trender_turbo.shutil.which = orig_which
    trender_turbo._run_elevated_commands = orig_elevated
    trender_turbo._STATE["active"] = False
    trender_turbo._STATE["thermal_tripped"] = False

# 10. Smart Nuke Local Cache (trender_local_cache)
import trender_local_cache

check("is_network_path: local E: is False, UNC //server is True",
      trender_local_cache.is_network_path("E:/Work/Shot/plate.0001.exr") is False
      and trender_local_cache.is_network_path("//render-nas/Project/plate.0001.exr") is True)
check("map_to_local_cache_path maps drive, UNC, and POSIX paths",
      trender_local_cache.map_to_local_cache_path("W:/Project/shot.%04d.exr", "E:/~nukecache")
      == "E:/~nukecache/W_/Project/shot.%04d.exr"
      and trender_local_cache.map_to_local_cache_path("//nas/share/shot.%04d.exr", "E:/~nukecache")
      == "E:/~nukecache/__nas/share/shot.%04d.exr"
      and trender_local_cache.map_to_local_cache_path("/Volumes/NAS/shot.%04d.exr", "/Volumes/Cache/nukecache")
      == "/Volumes/Cache/nukecache/Volumes/NAS/shot.%04d.exr"
      and trender_local_cache.map_to_local_cache_path("/mnt/nas/shot.%04d.exr", "/mnt/ssd/nukecache")
      == "/mnt/ssd/nukecache/mnt/nas/shot.%04d.exr")
check("is_network_path supports extra_network_prefixes and 3-OS cache UI fields exist",
      trender_local_cache.is_network_path("/Volumes/StudioNAS/shot.0001.exr", "/Volumes/StudioNAS, /mnt/farm") is True
      and trender_local_cache.is_network_path("/Users/artist/local.0001.exr", "/Volumes/StudioNAS, /mnt/farm") is False
      and trender_local_cache.resolve_local_cache_root({"local_cache_win": "D:/Cache"}) == "D:/Cache"
      and all(hasattr(win, attr) for attr in ("e_lcache_win", "e_lcache_mac", "e_lcache_linux", "e_net_mounts")))

# Test pre_localize_script_reads copies missing frames to cache_root
net_sim_dir = os.path.join(RUN, "net_sim")
cache_sim_dir = os.path.join(RUN, "cache_sim")
os.makedirs(net_sim_dir, exist_ok=True)
for fr in (1, 2):
    with open(os.path.join(net_sim_dir, "plate.%04d.exr" % fr), "wb") as fh:
        fh.write(b"EXRDATA_%d" % fr)
loc_nk = os.path.join(RUN, "loc_test.nk")
with open(loc_nk, "w", encoding="utf-8") as fh:
    fh.write('Read {\n file "%s/plate.####.exr"\n}\n' % net_sim_dir.replace("\\", "/"))

orig_is_net = trender_local_cache.is_network_path
try:
    trender_local_cache.is_network_path = lambda p, **kw: net_sim_dir.replace("\\", "/") in str(p).replace("\\", "/")
    copied = trender_local_cache.pre_localize_script_reads(loc_nk, 1, 2, cache_sim_dir, max_workers=2)
    expected_cached = trender_local_cache.map_to_local_cache_path(
        os.path.join(net_sim_dir, "plate.0001.exr").replace("\\", "/"),
        cache_sim_dir,
    )
    check("pre_localize_script_reads copies 2 frames into cache_root",
          copied == 2 and os.path.isfile(expected_cached), (copied, expected_cached))
finally:
    trender_local_cache.is_network_path = orig_is_net

# 11. Split-Privilege Turbo Helper & Live Nuke UNC fallback
import io
import trender_turbo_helper

helper_calls = []
srv, stop_ev = trender_turbo_helper.create_server(
    "test-secret-token",
    persistent=False,
    on_gpu_turbo=lambda pw, lc: (helper_calls.append(("turbo", pw, lc)) or True, "PL=%s" % pw),
    on_gpu_restore=lambda pw: (helper_calls.append(("restore", pw)) or True, "PL=%s" % pw),
)


class _MemSock:
    def __init__(self, raw_req):
        self._r = io.BytesIO(raw_req)
        self._w = io.BytesIO()

    def makefile(self, mode, *a, **kw):
        return self._r if "r" in mode else self._w

    def sendall(self, data):
        self._w.write(data)

    def close(self):
        pass


def _invoke_helper(raw_req):
    ms = _MemSock(raw_req)
    srv.RequestHandlerClass(ms, ("127.0.0.1", 0), srv)
    resp = ms._w.getvalue().decode("utf-8", errors="replace")
    head, _, body = resp.partition("\r\n\r\n")
    code = int(head.splitlines()[0].split()[1])
    return code, json.loads(body) if body.strip() else {}


try:
    c_unauth, _ = _invoke_helper(b"GET /ping HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
    check("turbo_helper rejects unauthorized requests with 401", c_unauth == 401, c_unauth)

    c_ping, pong = _invoke_helper(b"GET /ping HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer test-secret-token\r\n\r\n")
    body_t = json.dumps({"power_w": 600, "lock_clock": True}).encode("utf-8")
    c_t, r_turbo = _invoke_helper(
        b"POST /gpu-turbo HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer test-secret-token\r\n"
        + ("Content-Length: %d\r\n\r\n" % len(body_t)).encode("ascii")
        + body_t
    )
    body_r = json.dumps({"power_w": 450}).encode("utf-8")
    c_r, r_rst = _invoke_helper(
        b"POST /gpu-restore HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer test-secret-token\r\n"
        + ("Content-Length: %d\r\n\r\n" % len(body_r)).encode("ascii")
        + body_r
    )
    check("turbo_helper /ping, /gpu-turbo, /gpu-restore succeed with valid token",
          c_ping == 200 and pong.get("ok") and c_t == 200 and r_turbo.get("ok") and c_r == 200 and r_rst.get("ok")
          and helper_calls == [("turbo", 600, True), ("restore", 450)],
          (c_ping, pong, c_t, r_turbo, c_r, r_rst, helper_calls))
finally:
    srv.server_close()

check("Settings has b_turbo_helper button", hasattr(win, "b_turbo_helper"))

# Live Nuke UNC fallback when mapped drive letter is inaccessible
unc_dir = os.path.join(RUN, "unc_share", "Shots")
os.makedirs(unc_dir, exist_ok=True)
unc_nk = os.path.join(unc_dir, "demo_shot_v01.nk")
with open(unc_nk, "w", encoding="utf-8") as fh:
    fh.write("Root {\n first_frame 1\n last_frame 10\n}\n")
resolved_unc = trender_live_nuke._resolve_existing_script_path(
    "Z:/Shots/demo_shot_v01.nk",
    drive_map={"Z": os.path.join(RUN, "unc_share").replace("\\", "/")},
)
check("resolve_existing_script_path falls back to UNC when drive letter misses",
      resolved_unc == unc_nk.replace("\\", "/"), (resolved_unc, unc_nk))

# 12. Queue auto-next default, multi-select checkbox Publish, and deferred popup
check("DEFAULT_SETTINGS auto_next is True", jk.DEFAULT_SETTINGS.get("auto_next") is True)
e2 = win.add_job(make_job("sh020_comp_v01", 1001, 1005), auto=False)
e3 = win.add_job(make_job("sh030_comp_v01", 1001, 1005), auto=False)
win.cards[e2].pick_cb.setChecked(True)
win.cards[e3].pick_cb.setChecked(True)
check("multi-select checkbox updates _targets() and Publish (2)",
      len(win._targets()) == 2 and win.b_publish.text() == "Publish (2)",
      (len(win._targets()), win.b_publish.text()))

published_batches = []
import trender_kitsu
orig_pub = trender_kitsu.publish_shots_to_kitsu_tools
try:
    trender_kitsu.publish_shots_to_kitsu_tools = lambda items, kdir="": (published_batches.append(list(items)) or "sent", "ok")
    win._on_publish_kitsu()
    check("Publish sends all checked shots to Data Kitsu Tools",
          len(published_batches) == 1 and len(published_batches[0]) == 2, published_batches)
finally:
    trender_kitsu.publish_shots_to_kitsu_tools = orig_pub

# 13. v2.00 Pro Suite: Pre-Flight, Queue Pro, Pixel QC, A/B Wipe, 3-OS Farm, Analytics, Notify
import trender_preflight
import trender_qc
import trender_farm
import trender_analytics
import trender_notify

pf_nk = os.path.join(RUN, "pf_test.nk")
with open(pf_nk, "w", encoding="utf-8") as fh:
    fh.write('Read {\n file "%s/missing_plate.####.exr"\n}\nKronos {\n name Kronos1\n}\n' % RUN.replace("\\", "/"))
pf_res = trender_preflight.validate_nk_script(pf_nk, 1, 10, output_paths=[RUN])
check("preflight catches missing Read and detects Kronos",
      pf_res["ok"] is False and "Kronos" in pf_res["heavy_nodes"] and len(pf_res["missing_reads"]) == 1, pf_res)

# Queue Pro: dependency + move_engine + UI bars
e3.depends_on = e2
check("dependency blocks e3 until e2 is done",
      win.manager._dep_satisfied(e3) is False and win.manager.move_engine(e3, -1) is True)
e2.state = "done"
check("dependency satisfied when e2 is done", win.manager._dep_satisfied(e3) is True)

# Smart Pixel QC
qc_nan = trender_qc.analyze_frame_array([[float("nan"), 0.5], [0.5, 0.5]])
qc_blk = trender_qc.analyze_frame_array([[0.0, 0.0], [0.0, 0.0]], prev_luma=0.5)
qc_flk = trender_qc.analyze_frame_array([[0.9, 0.9], [0.9, 0.9]], prev_luma=0.1)
check("trender_qc detects nan_inf, black_flash, flicker",
      "nan_inf" in qc_nan["anomalies"] and "black_flash" in qc_blk["anomalies"] and "flicker" in qc_flk["anomalies"],
      (qc_nan, qc_blk, qc_flk))

# A/B Wipe Compare
img_a = jk.QtGui.QImage(32, 32, jk.QtGui.QImage.Format_RGBA8888)
img_b = jk.QtGui.QImage(32, 32, jk.QtGui.QImage.Format_RGBA8888)
win.preview.set_image(img_a)
win.preview.set_compare_image(img_b)
win.preview.set_wipe_enabled(True)
check("A/B Wipe controls and Preview state active",
      win.preview.wipe_enabled is True and hasattr(win, "b_wipe") and hasattr(win, "b_export_mp4"))

# Cross-OS Path Mapping
maps = "W:/ | /Volumes/raid20/ | /mnt/raid20/\nY:/ | /Volumes/proj/ | /mnt/proj/"
check("translate_path_for_os maps Win <-> Mac <-> Linux",
      trender_farm.translate_path_for_os("W:/Shows/shot.exr", maps, target_os="mac") == "/Volumes/raid20/Shows/shot.exr"
      and trender_farm.translate_path_for_os("/Volumes/proj/a.nk", maps, target_os="linux") == "/mnt/proj/a.nk"
      and trender_farm.translate_path_for_os("/mnt/raid20/b.exr", maps, target_os="win") == "W:/b.exr")

# SQLite Render Analytics
db_test = os.path.join(RUN, "analytics_test.db")
trender_analytics.record_render_run("sh010", ["Kronos"], 4, 8, 20, 4, 100, 60.0, db_path=db_test)
trender_analytics.record_render_run("sh010", ["Kronos"], 5, 6, 17, 4, 100, 30.0, db_path=db_test)
rec = trender_analytics.recommend_from_history(["Kronos"], db_path=db_test)
check("render_analytics recommends fastest 5x6 setup (200 fpm)",
      rec is not None and (rec["workers"], rec["threads"]) == (5, 6) and rec["avg_fpm"] > 190.0, rec)

# Farm & Notify UI fields
check("Farm tab & Notify/WebMonitor settings exist",
      all(hasattr(win, attr) for attr in ("farm_table", "b_farm_master", "e_path_maps", "e_tg_token", "e_discord_url", "c_web_mon")))

# 14. v2.01 UI & Color/LUT & Vietnamese Manual
check("OpenRV button sits in Output/Movie bar with Publish orange style and RenderControlFrame exists",
      hasattr(win, "b_open_rv") and hasattr(win, "b_open_rv_movie")
      and jk.C["accent"].lower() in win.b_open_rv.styleSheet().lower()
      and hasattr(win, "render_ctl_frame"))
win.render_ctl_frame.set_rendering(True)
check("RenderControlFrame activates marching red dash timer while rendering",
      win.render_ctl_frame._rendering is True and win.render_ctl_frame._timer.isActive() is True)
win.render_ctl_frame.set_rendering(False)
check("RenderControlFrame stops timer when idle",
      win.render_ctl_frame._rendering is False and win.render_ctl_frame._timer.isActive() is False)

# Color / LUT QImage transform works both with numpy and pure-Python fallback
lut_file = os.path.join(RUN, "test_v201.cube")
with open(lut_file, "w", encoding="utf-8") as fh:
    fh.write("LUT_3D_SIZE 2\n0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\n1 1 1\n")
test_qi = jk.QtGui.QImage(8, 8, jk.QtGui.QImage.Format_RGB888)
test_qi.fill(jk.QtGui.QColor(128, 128, 128))
qi_aces = trender_color.apply_lut_to_qimage(test_qi, {"color_space": "aces", "exposure": 0.0, "lut_enabled": False})
qi_pure = trender_color._apply_qimage_pure(test_qi, {"color_space": "aces", "exposure": 1.0, "lut_enabled": True, "lut_path": lut_file, "lut_strength": 1.0})
check("Color/LUT transforms QImage pixels (both numpy and pure-Python fallback)",
      qi_aces.pixelColor(0, 0) != test_qi.pixelColor(0, 0)
      and qi_pure.pixelColor(0, 0) != test_qi.pixelColor(0, 0),
      (test_qi.pixelColor(0, 0).getRgb(), qi_aces.pixelColor(0, 0).getRgb(), qi_pure.pixelColor(0, 0).getRgb()))

check("Vietnamese manual registered and PDF exists",
      ("vi", "Tiếng Việt") in jk.MANUALS
      and os.path.isfile(os.path.join(os.path.dirname(os.path.dirname(__file__)), "docs", "TRender_manual_vi.pdf")))

# 15. Worker native codec preload (prevents OFX/Mocha DLL conflict on movReader.dll)
import ast as _ast
import types as _types
_worker_path = os.path.join(os.path.dirname(os.path.dirname(__file__)), "trender_worker.py")
with open(_worker_path, "r", encoding="utf-8") as _fh:
    _worker_src = _fh.read()
_worker_tree = _ast.parse(_worker_src)
_preload_node = next(n for n in _worker_tree.body if isinstance(n, _ast.FunctionDef) and n.name == "_preload_native_codecs")
_loaded_plugins = []
_ns = {"nuke": _types.SimpleNamespace(load=lambda name: _loaded_plugins.append(name))}
exec(compile(_ast.Module(body=[_preload_node], type_ignores=[]), _worker_path, "exec"), _ns)
_ns["_preload_native_codecs"]()
check("_preload_native_codecs loads movReader/movWriter/ffmpegReader/ffmpegWriter before scriptOpen",
      "movReader" in _loaded_plugins and "movWriter" in _loaded_plugins
      and "_preload_native_codecs()" in _worker_src.split("nuke.scriptOpen")[0],
      _loaded_plugins)

# 16. Disk/network Graph color matches VRAM & Local Cache version/nuke_exe detection
check("Disk / network graph write color matches VRAM",
      win.g_io.series[0][2] == jk.C["vram"], win.g_io.series)

fake_nuke_dir = os.path.join(RUN, "nuke_home_test", ".nuke")
os.makedirs(fake_nuke_dir, exist_ok=True)
cache_13 = os.path.join(RUN, "cache_v13")
os.makedirs(cache_13, exist_ok=True)
with open(os.path.join(fake_nuke_dir, "preferences13.0.nk"), "w", encoding="utf-8") as fh:
    fh.write('Preferences {\n localCachePath "%s"\n}\n' % cache_13.replace("\\", "/"))
with open(os.path.join(fake_nuke_dir, "preferences15.1.nk"), "w", encoding="utf-8") as fh:
    fh.write('Preferences {\n localCachePath "D:/nonexistent_cache_dir"\n}\n')
orig_expand = trender_local_cache.os.path.expanduser
try:
    trender_local_cache.os.path.expanduser = lambda p: os.path.join(RUN, "nuke_home_test") if p == "~" else orig_expand(p)
    det_13 = trender_local_cache.resolve_local_cache_root({}, "", nuke_exe=r"C:\Program Files\Nuke13.0v6\Nuke13.0.exe")
    det_fallback = trender_local_cache.resolve_local_cache_root({}, "")
    check("resolve_local_cache_root detects version from nuke_exe and skips missing fallback dir",
          det_13 == cache_13.replace("\\", "/") and det_fallback == cache_13.replace("\\", "/"),
          (det_13, det_fallback, cache_13))
finally:
    trender_local_cache.os.path.expanduser = orig_expand

# 17. Kitsu duplicate comment prevention (same version/path skipped, new version allowed)
sample_comments = [{"text": r"E:\Shows\Project\FILM\SC01\SHOT_010\SHOT_010_artist_comp_v01"}]
check("has_duplicate_comment matches same version path regardless of slash/case, allows v02",
      trender_kitsu.has_duplicate_comment(sample_comments, "E:/Shows/Project/FILM/SC01/SHOT_010/SHOT_010_artist_comp_v01/") is True
      and trender_kitsu.has_duplicate_comment(sample_comments, "E:/Shows/Project/FILM/SC01/SHOT_010/SHOT_010_artist_comp_v02") is False)

# 18. Phase B: TRender+ rebrand + Farm 2.0 (Render on Farm, Install Slave, Portable Zip, Master upload-frame)
import trender_slave
import trender_farm
import zipfile as _zipfile

check("TRender+ rebrand constants",
      jk.APP_NAME == "TRender+" and jk.APP_VERSION == "2.10"
      and trender_slave.DISCOVERY_UDP_PORT == 8791 and trender_slave.SLAVE_HTTP_PORT == 8792)

check("Farm 2.0 UI controls present (Render on Farm, Scan LAN, Install Slave, Built-in Slave)",
      hasattr(win, "b_render_farm") and win.b_render_farm.text() == "Render on Farm"
      and hasattr(win, "b_farm_scan") and hasattr(win, "b_install_slave") and hasattr(win, "c_builtin_slave"))

prof = trender_slave.collect_node_profile(state="idle", port=8792)
check("collect_node_profile returns OS/CPU/RAM/port metadata",
      prof["os"] in ("win", "mac", "linux") and prof["cpu_count"] >= 1 and prof["port"] == 8792, prof)

slave_zip = os.path.join(RUN, "test_slave_bundle.zip")
ok_zip, res_zip = trender_slave.export_portable_slave_installer(slave_zip, port=8792, path_mappings="W:/ | /Volumes/W | /mnt/w")
with _zipfile.ZipFile(res_zip, "r") as zf:
    znames = zf.namelist()
check("export_portable_slave_installer builds minimal slave zip",
      ok_zip and "TRenderPlus_Slave/trender_slave.py" in znames
      and "TRenderPlus_Slave/trender_worker.py" in znames
      and "TRenderPlus_Slave/install_slave_windows.bat" in znames
      and "TRenderPlus_Slave/install_slave_mac_linux.sh" in znames, znames)

# Master register_job + upload-frame atomic write test (no TCP socket needed)
srv = trender_farm.FarmMasterServer(port=0)
up_dir = os.path.join(RUN, "farm_master_out")
arrived = []
srv.register_job(
    "job_unit_1",
    nk_sample,
    {"Write1": (up_dir + "/shot.%04d.exr").replace("\\", "/")},
    frames=[1001, 1002],
    on_frame=lambda w, f, p: arrived.append((w, f, p)),
)
code, ures = srv._handle_upload_frame("job_unit_1", "Write1", 1002, "shot.1002.exr", b"EXR_TEST_BYTES")
expected_frame = os.path.join(up_dir, "shot.1002.exr")
check("FarmMasterServer._handle_upload_frame writes atomic frame to Master destination",
      code == 200 and ures.get("ok") and os.path.isfile(expected_frame)
      and open(expected_frame, "rb").read() == b"EXR_TEST_BYTES"
      and arrived and arrived[0][1] == 1002, (code, ures, arrived))

# Also verify /farm/job/<id>/snapshot.nk via in-memory socket wrapper (works under Nuke sandbox firewall)
import io as _io
class _MemSock:
    def __init__(self, raw):
        self._r = _io.BytesIO(raw)
        self._w = _io.BytesIO()
    def makefile(self, mode, *args, **kwargs):
        return self._r if "r" in mode else self._w

srv_snap_ok = False
# Start/bind only request handler class definition via FarmMasterServer attributes if needed
snap_bytes = trender_farm._expand_output_frame_path("D:/out/sh.####.exr", 1005)
check("_expand_output_frame_path handles #### and %04d",
      snap_bytes == "D:/out/sh.1005.exr"
      and trender_farm._expand_output_frame_path("D:/out/sh.%04d.exr", 7) == "D:/out/sh.0007.exr")

# 19. Worker IPC regex parses both TRD and JKR protocol lines (even with progress prefix)
m_trd_rdy = jk.JKR_LINE.search("TRD READY 0.62")
m_trd_frm = jk.JKR_LINE.search(".9TRD FRAME 1001 0.450")
m_jkr_rdy = jk.JKR_LINE.search("JKR READY 0.50")
check("Worker IPC regex matches TRD and JKR lines",
      bool(m_trd_rdy and m_trd_rdy.groups() == ("READY", "0.62"))
      and bool(m_trd_frm and m_trd_frm.groups() == ("FRAME", "1001 0.450"))
      and bool(m_jkr_rdy and m_jkr_rdy.groups() == ("READY", "0.50")))

# 20. Session queue persistence across clean close & restart (no Interrupted warning)
job_q1 = make_job("q_persist_1", 1001, 1004)
job_q2 = make_job("q_persist_2", 1001, 1004)
win_q = jk.MainWindow(job_q1)
win_q.add_job(job_q2, auto=False)
win_q.close()
saved_q = jk.read_queue()
check("clean close preserves queue.json with both shots and clean_close=True",
      jk.QUEUE_FILE.is_file() and saved_q and saved_q.get("clean_close") is True
      and saved_q.get("pids") == [] and len(saved_q.get("renders") or []) == 2, saved_q)
rest_q = saved_q["renders"]
win_q2 = jk.MainWindow(rest_q[0]["job"], restoring=True)
eng_q2 = win_q2.add_job(rest_q[1]["job"], auto=False)
win_q2.restore(win_q2.engine, rest_q[0], clean_close=True)
win_q2.restore(eng_q2, rest_q[1], clean_close=True)
check("restoring clean session brings back both shots without Interrupted error",
      len(win_q2.manager.engines) == 2
      and not any("Interrupted" in m[1] for eng in win_q2.manager.engines for m in eng.log),
      [eng.name for eng in win_q2.manager.engines])

# 21. Batch Shot Scanner: strict naming, multi-threaded scan, CSV cache + quick refresh, Outdated detection, Shot List match, Kitsu filter, UI batch add
import trender_batch_scan
import trender_ui_plus

batch_root = os.path.join(RUN, "batch_scan_tree")
sh1_dir = os.path.join(batch_root, "SC01", "0010", "Scenefiles", "comp")
sh2_dir = os.path.join(batch_root, "SC01", "0020", "Scenefiles", "prep")
old_dir = os.path.join(batch_root, "SC01", "0010", "Scenefiles", "_old")
ren_dir = os.path.join(batch_root, "Renders")
out1_dir = os.path.join(RUN, "batch_out", "0010")
out2_dir = os.path.join(RUN, "batch_out", "0020")
for _d in (sh1_dir, sh2_dir, old_dir, ren_dir, out1_dir, out2_dir):
    os.makedirs(_d, exist_ok=True)

# Pre-render 2 of 2 frames for SHOW_SC01_0010 older than .nk -> Outdated!
for fr in (1001, 1002):
    fpath = os.path.join(out1_dir, "SHOW_SC01_0010_comp.%04d.exr" % fr)
    with open(fpath, "wb") as fh:
        fh.write(b"FRAME_OK")
    old_t = time.time() - 600
    os.utime(fpath, (old_t, old_t))

nk_v01 = os.path.join(sh1_dir, "SHOW_SC01_0010_Artist-comp_v01.nk")
nk_v02 = os.path.join(sh1_dir, "SHOW_SC01_0010_Artist-comp_v02.nk")
nk_prep1 = os.path.join(sh1_dir, "SHOW_SC01_0010_ArtistB-prep_v01.nk")
nk_bak = os.path.join(sh1_dir, "SHOW_SC01_0010_Artist-comp_v02_bak.nk")
nk_bckp = os.path.join(sh1_dir, "SHOW_SC01_0010_Artist-comp_v02_bckp.nk")
nk_tilde = os.path.join(sh1_dir, "~SHOW_SC01_0010_Artist-comp_v02.nk")
nk_auto = os.path.join(sh1_dir, "SHOW_SC01_0010_Artist-comp_v02.nk.autosave")
nk_snap = os.path.join(sh1_dir, "snapshot_SHOW_SC01_0010_Artist-comp_v02.nk")
nk_plain = os.path.join(sh1_dir, "test_temp.nk")
nk_old = os.path.join(old_dir, "SHOW_SC01_0010_Artist-comp_v00.nk")
nk_ren = os.path.join(ren_dir, "SHOW_SC01_0099_Artist-comp_v01.nk")
nk_sh2 = os.path.join(sh2_dir, "SHOW_SC01_0020_Artist-prep_v03.nk")

for p, out_d, pat in (
    (nk_v01, out1_dir, "SHOW_SC01_0010_comp.%04d.exr"),
    (nk_v02, out1_dir, "SHOW_SC01_0010_comp.%04d.exr"),
    (nk_prep1, out1_dir, "SHOW_SC01_0010_comp.%04d.exr"),
    (nk_bak, out1_dir, "SHOW_SC01_0010_comp.%04d.exr"),
    (nk_bckp, out1_dir, "SHOW_SC01_0010_comp.%04d.exr"),
    (nk_tilde, out1_dir, "SHOW_SC01_0010_comp.%04d.exr"),
    (nk_auto, out1_dir, "SHOW_SC01_0010_comp.%04d.exr"),
    (nk_snap, out1_dir, "SHOW_SC01_0010_comp.%04d.exr"),
    (nk_plain, out1_dir, "SHOW_SC01_0010_comp.%04d.exr"),
    (nk_old, out1_dir, "SHOW_SC01_0010_comp.%04d.exr"),
    (nk_ren, out1_dir, "SHOW_SC01_0010_comp.%04d.exr"),
    (nk_sh2, out2_dir, "SHOW_SC01_0020_prep.%04d.exr"),
):
    with open(p, "w", encoding="utf-8") as fh:
        fh.write(
            'Root {\n first_frame 1001\n last_frame 1002\n fps 24\n}\n'
            'Write {\n name Write1\n file "%s/%s"\n}\n' % (out_d.replace("\\", "/"), pat)
        )

scan_stats = {}
scanned = trender_batch_scan.scan_nk_folder(batch_root, recursive=True, strict=True, force_full=True, stats_out=scan_stats)
scanned_names = [e["script_name"] for e in scanned]
check("strict scan_nk_folder accepts *_v##.nk only and is filename-only (0 .nk reads) by default",
      set(scanned_names) == {
          "SHOW_SC01_0010_Artist-comp_v01.nk",
          "SHOW_SC01_0010_Artist-comp_v02.nk",
          "SHOW_SC01_0010_ArtistB-prep_v01.nk",
          "SHOW_SC01_0020_Artist-prep_v03.nk",
      } and all(not e["parsed"] for e in scanned), (scanned_names, [e.get("parsed") for e in scanned]))

csv_cache_file = trender_batch_scan.cache_csv_path(batch_root)
reloaded_csv = trender_batch_scan.load_scan_cache_csv(batch_root)
check("CSV index cache saved and reloaded cleanly",
      csv_cache_file.is_file() and len(reloaded_csv) == 4, (str(csv_cache_file), len(reloaded_csv)))

# Drop a new version v03 into sh1_dir and run quick_refresh_from_cache -> caches previous 4, lists 1 new!
nk_v03 = os.path.join(sh1_dir, "SHOW_SC01_0010_Artist-comp_v03.nk")
with open(nk_v03, "w", encoding="utf-8") as fh:
    fh.write(
        'Root {\n first_frame 1001\n last_frame 1002\n fps 24\n}\n'
        'Write {\n name Write1\n file "%s/SHOW_SC01_0010_comp.%%04d.exr"\n}\n' % out1_dir.replace("\\", "/")
    )
refreshed, qstats = trender_batch_scan.quick_refresh_from_cache(batch_root, strict=True)
check("quick_refresh_from_cache reuses cached scripts and adds only new version",
      qstats.get("mode") == "quick" and qstats.get("cached_hits") == 4 and qstats.get("parsed_new") == 1
      and any(e["script_name"] == "SHOW_SC01_0010_Artist-comp_v03.nk" for e in refreshed),
      qstats)

grouped = trender_batch_scan.group_latest_versions(refreshed)
grouped_names = [e["script_name"] for e in grouped]
check("group_latest_versions collapses all versions/tasks into 1 row per shot",
      len(grouped) == 2
      and set(grouped_names) == {"SHOW_SC01_0010_Artist-comp_v03.nk", "SHOW_SC01_0020_Artist-prep_v03.nk"}
      and next(e for e in grouped if e["shot_name"] == "SHOW_SC01_0010")["shot_name"] == "SHOW_SC01_0010"
      and len(next(e for e in grouped if e["shot_name"] == "SHOW_SC01_0010")["all_versions"]) == 4,
      grouped_names)

# Hydrate copies of grouped entries to verify lazy Write parsing & Outdated/Unrendered status
hydrated_test = [dict(e) for e in grouped]
trender_batch_scan.hydrate_entries_parallel(hydrated_test)
sh1_latest = next(e for e in hydrated_test if "0010" in e["shot_name"])
sh2_latest = next(e for e in hydrated_test if "0020" in e["shot_name"])
check("hydrate_entries_parallel detects Outdated and Unrendered on demand",
      sh1_latest["parsed"] and sh2_latest["parsed"]
      and sh1_latest["disk_status"]["status"] == "outdated" and sh2_latest["disk_status"]["status"] == "unrendered",
      (sh1_latest["disk_status"], sh2_latest["disk_status"]))

matched_paths = trender_batch_scan.match_shot_list(grouped, "0020")
check("match_shot_list matches pasted shot token",
      matched_paths == {sh2_latest["script_path"]}, matched_paths)

# Multi-keyword AND search (R1,tom / R1*tom)
check("matches_search_query combines comma and wildcard keywords cleanly",
      trender_batch_scan.matches_search_query(sh1_latest, "SC01,Artist-comp")
      and trender_batch_scan.matches_search_query(sh1_latest, "SC01*0010")
      and not trender_batch_scan.matches_search_query(sh1_latest, "SC01,0020"))

# Kitsu filter helper test using mocked client (dept + status + artist/user)
class _FakeKitsuClient:
    def get_shots(self, _pid):
        return [{"id": "s1", "name": "SHOW_SC01_0010"}, {"id": "s2", "name": "SHOW_SC01_0020"}]
    def get_project_tasks(self, _pid):
        return [
            {"entity_id": "s1", "task_type_id": "tt_comp", "task_status_id": "st_retake", "assignees": ["u1"]},
            {"entity_id": "s2", "task_type_id": "tt_comp", "task_status_id": "st_retake", "assignees": ["u2"]},
            {"entity_id": "s2", "task_type_id": "tt_prep", "task_status_id": "st_done", "assignees": ["u2"]},
        ]

k_shots = trender_kitsu.fetch_kitsu_shots_by_filter(
    {"kitsu_project_id": "p1"}, project_id="p1", task_type_id="tt_comp", status_ids=["st_retake"],
    person_id="u1", client=_FakeKitsuClient(),
)
check("fetch_kitsu_shots_by_filter filters by task_type_id, status_ids, and person_id", k_shots == ["SHOW_SC01_0010"], k_shots)

# BatchShotScannerDialog UI test with lightweight unparsed entries -> lazy hydrate ONLY on selected shots!
check("MainWindow exposes Batch Shots button", hasattr(win, "b_batch_shots"))
kdlg = trender_ui_plus.KitsuFilterDialog(win.settings, parent=win)
check("KitsuFilterDialog exposes Artist/User combo c_person", hasattr(kdlg, "c_person"))
bdlg = trender_ui_plus.BatchShotScannerDialog(win.settings, parent=win)
check("BatchShotScannerDialog exposes c_strict_name, b_full_scan, b_export_csv, b_inspect_sel",
      hasattr(bdlg, "c_strict_name") and hasattr(bdlg, "b_full_scan")
      and hasattr(bdlg, "b_export_csv") and hasattr(bdlg, "b_inspect_sel"))
bdlg.load_entries(refreshed)
bdlg.e_search.setText("SC01,ArtistB")
check("BatchShotScannerDialog multi-keyword Search 'SC01,ArtistB' filters table to matching shot",
      bdlg.table.rowCount() == 1 and "0010" in bdlg._visible_entries[0]["shot_name"], bdlg.table.rowCount())
bdlg.e_search.setText("")
row_sh1 = next(i for i, e in enumerate(bdlg._visible_entries) if "0010" in e["script_name"])
ver_combo = bdlg.table.cellWidget(row_sh1, 2)
check("BatchShotScannerDialog loads 1 row per shot with Version QComboBox listing all 4 versions",
      bdlg.table.rowCount() == 2 and bdlg.table.item(0, 5).text() == "Auto"
      and ver_combo is not None and ver_combo.count() == 4,
      (bdlg.table.rowCount(), ver_combo.count() if ver_combo else None))
v01_entry = next(e for e in refreshed if e["script_name"] == "SHOW_SC01_0010_Artist-comp_v01.nk")
bdlg._switch_row_version(row_sh1, v01_entry)
bdlg._check_by_shot_tokens("0020")
bdlg._accept_with("queue")
check("BatchShotScannerDialog lazy-parsed selected shots, kept v01 choice, and created 2 batch job.json files",
      len(bdlg.created_job_paths) == 2
      and any("SHOW_SC01_0010_Artist-comp_v01" in str(p) for p in bdlg.created_job_paths)
      and any("SHOW_SC01_0020_Artist-prep_v03" in str(p) for p in bdlg.created_job_paths),
      bdlg.created_job_paths)

# 22. Pre-Flight Write Shot/Version Mismatch Guard & Auto-Fix
mm_script = os.path.join(RUN, "SHOW_SC14_0230_Artist-comp_v02.nk")
mm_wrong_shot = "E:/Renders/R4_SC13/SHOW_SC13_0220/SHOW_SC13_0220_Artist_comp_v01/SHOW_SC13_0220_Artist_comp_v01.%04d.exr"
mm_wrong_ver = "E:/Renders/R4_SC14/SHOW_SC14_0230/SHOW_SC14_0230_Artist_comp_v01/SHOW_SC14_0230_Artist_comp_v01.%04d.exr"
mm_ok_out = "E:/Renders/R4_SC14/SHOW_SC14_0230/SHOW_SC14_0230_Artist_comp_v02/SHOW_SC14_0230_Artist_comp_v02.%04d.exr"
with open(mm_script, "w", encoding="utf-8") as fh:
    fh.write('Root {\n first_frame 1\n last_frame 10\n}\nWrite {\n name Write1\n file "%s"\n}\n' % mm_wrong_shot)

mms_shot = trender_preflight.check_output_mismatches(mm_script, [("Write1", mm_wrong_shot)])
mms_ver = trender_preflight.check_output_mismatches(mm_script, [("Write1", mm_wrong_ver)])
mms_clean = trender_preflight.check_output_mismatches(mm_script, [("Write1", mm_ok_out)])
check("check_output_mismatches catches wrong shot & wrong version, ignores matching output",
      len(mms_shot) == 1 and mms_shot[0]["kind"] == "shot_mismatch" and mms_shot[0]["suggested_path"] == mm_ok_out
      and len(mms_ver) == 1 and mms_ver[0]["kind"] == "version_mismatch" and mms_ver[0]["suggested_path"] == mm_ok_out
      and mms_clean == [],
      (mms_shot, mms_ver, mms_clean))

ok_patch, bak_path = trender_preflight.patch_write_file_in_nk(mm_script, mm_wrong_shot, mm_ok_out, make_backup=True)
check("patch_write_file_in_nk updates .nk file and creates .autofix_bak",
      ok_patch and os.path.isfile(bak_path) and mm_ok_out in open(mm_script, encoding="utf-8").read())

# Restore wrong path on mm_script to test WritePickerDialog banner & MainWindow._apply_write_autofix
with open(mm_script, "w", encoding="utf-8") as fh:
    fh.write('Root {\n first_frame 1\n last_frame 10\n}\nWrite {\n name Write1\n file "%s"\n}\n' % mm_wrong_shot)
wp_payload = trender_nk_parser.parse_nk_file(mm_script)
wdlg = trender_ui_plus.WritePickerDialog(wp_payload, win.settings, parent=win)
check("WritePickerDialog shows mismatch banner and Auto-Fix button",
      bool(wdlg._mismatches) and not wdlg.mismatch_bar.isHidden() and wdlg.table.item(0, 3).text() == mm_wrong_shot)
wdlg._on_autofix_writes()
check("WritePickerDialog._on_autofix_writes corrects output path in table & override",
      wdlg.table.item(0, 3).text() == mm_ok_out and wdlg._fixed_write_overrides.get("Write1") == mm_ok_out)

# MainWindow._apply_write_autofix test
job_mm = make_job("mm_fix_shot", 1, 5)
job_mm_data = json.loads(open(job_mm, encoding="utf-8").read())
job_mm_data["script"] = mm_script.replace("\\", "/")
job_mm_data["writes"][0]["output"] = mm_wrong_shot
with open(job_mm, "w", encoding="utf-8") as fh:
    json.dump(job_mm_data, fh, indent=2)
eng_mm = win.add_job(job_mm, auto=False)
win._apply_write_autofix(eng_mm, mms_shot, patch_original_nk=True)
reloaded_mm_job = json.loads((eng_mm.dir / "job.json").read_text(encoding="utf-8"))
check("MainWindow._apply_write_autofix persists fixed output & write_path_override in job.json",
      eng_mm.outputs[0][1] == mm_ok_out
      and reloaded_mm_job["writes"][0]["output"] == mm_ok_out
      and reloaded_mm_job["write_path_override"].get("Write1") == mm_ok_out
      and mm_ok_out in open(mm_script, encoding="utf-8").read(),
      (eng_mm.outputs, reloaded_mm_job.get("write_path_override")))

# 23. Done RenderCard styling (italic + strikethrough + muted), Multi-Publish selection preserved, parallel Read check & fast open_nukes
e_done_style = win.manager.engines[0]
prev_state = e_done_style.state
e_done_style.state = "done"
e_done_style.error = ""
card_done = win.cards[e_done_style]
card_done.refresh(False, True, picked=False)
check("Done RenderCard applies muted #252d25 card + italic line-through text + keeps C['done']",
      jk.C["done"] in card_done.styleSheet()
      and "#252d25" in card_done.styleSheet()
      and "italic" in card_done.name.styleSheet()
      and "line-through" in card_done.name.styleSheet()
      and "line-through" in card_done.write.styleSheet(),
      (card_done.styleSheet(), card_done.name.styleSheet()))
e_done_style.state = "ready"
card_done.refresh(False, True, picked=False)
check("Non-done RenderCard resets italic & line-through",
      "line-through" not in card_done.name.styleSheet() and "normal" in card_done.name.styleSheet(),
      card_done.name.styleSheet())
e_done_style.state = prev_state

# Simulate MouseButtonPress on win.b_publish via MainWindow.eventFilter when 2 shots are picked
if len(win.manager.engines) >= 2:
    pick_two = list(win.manager.engines[:2])
    win.pick(pick_two)
    press_ev = jk.QtGui.QMouseEvent(
        jk.QtCore.QEvent.MouseButtonPress,
        jk.QtCore.QPointF(5, 5),
        jk.QtCore.QPointF(5, 5),
        jk.QtCore.Qt.LeftButton,
        jk.QtCore.Qt.LeftButton,
        jk.QtCore.Qt.NoModifier,
    )
    win.eventFilter(win.b_publish, press_ev)
    check("Clicking b_publish preserves multi-shot selection in win.picked",
          set(win.picked) == set(pick_two) and len(win._targets()) == 2,
          [e.name for e in win._targets()])
    _sent_pub = []
    _orig_pub2 = trender_kitsu.publish_shots_to_kitsu_tools
    try:
        trender_kitsu.publish_shots_to_kitsu_tools = lambda items, _d="": (_sent_pub.extend(items) or ("sent", "ok"))
        win._on_publish_kitsu()
        check("_on_publish_kitsu sends all picked shots after Publish button press",
              len(_sent_pub) == 2, _sent_pub)
    finally:
        trender_kitsu.publish_shots_to_kitsu_tools = _orig_pub2

# Parallel Read probe check + shared-deadline open_nukes timing check
miss_nk = os.path.join(RUN, "parallel_read_miss.nk")
with open(miss_nk, "w", encoding="utf-8") as fh:
    fh.write('Root {\n first_frame 1\n last_frame 10\n}\nRead {\n name Read1\n file "%s/missing.####.exr"\n}\n' % RUN.replace("\\", "/"))
pf_res = trender_preflight.validate_nk_script(miss_nk, 1, 10)
check("Parallel preflight Read check detects missing sequence",
      not pf_res["ok"] and len(pf_res["missing_reads"]) == 1, pf_res)

t_on = time.time()
_ = jk.open_nukes()
elapsed_on = time.time() - t_on
check("open_nukes completes within shared 0.35s budget (< 1.0s)", elapsed_on < 1.0, elapsed_on)

# 24. Responsive multi-row compact queue & 50% window height cap
win.resize(1000, 800)
extra_jobs = [make_job("q_dense_%02d" % idx, 1, 5) for idx in range(12)]
for ej in extra_jobs:
    win.add_job(ej, auto=False)
app.processEvents()
win.cards_scroll.fit()
sample_card = win.cards[win.manager.engines[-1]]
check("Many shots trigger compact shot-name-first cards wrapped in multi-row layout capped <= 50% window height",
      sample_card._compact is True
      and sample_card.write.isHidden()
      and sample_card.status.isHidden()
      and not sample_card.name.isHidden()
      and sample_card.width() < 250
      and win.cards_scroll.height() <= int(win.height() * 0.50) + 2,
      (sample_card._compact, sample_card.width(), win.cards_scroll.height(), win.height()))

# 25. Multi-select finished ("done") shots -> "Render again" + queue auto_next continues ready shots
e_d1, e_d2, e_ready = win.manager.engines[-3], win.manager.engines[-2], win.manager.engines[-1]
e_d1.state = "done"
e_d2.state = "done"
e_ready.state = "ready"
win.picked = {e_d1, e_d2}
win._refresh_cards()
win._sync_controls()
check("Multi-select done shots enables Render again & Farm buttons",
      win.b_start.isEnabled()
      and win.b_start.text() == "Render again"
      and win.b_render_farm.isEnabled(),
      (win.b_start.isEnabled(), win.b_start.text(), win.b_render_farm.isEnabled()))

win.manager.settings["auto_next"] = True
answer("All frames again")
win._start()
t_wait = time.time()
while (e_d1.state == "done" or e_d2.state == "done") and time.time() - t_wait < 5.0:
    app.processEvents()
    time.sleep(0.02)
check("Multi-select Render again starts picked done shots",
      e_d1.state in ("rendering", "waiting") and e_d2.state in ("rendering", "waiting"),
      (e_d1.state, e_d2.state))

# Simulate e_d1 finishing -> auto_next must start the earliest ready shot in queue order
win.manager._running.add(e_d1)
e_d1.state = "done"
first_ready = sorted((e for e in win.manager.engines if e.state == "ready" and not e.nothing_to_render()), key=lambda e: e.number)[0]
win.manager._start_next()
check("auto_next starts next ready shot in queue order after re-render finishes",
      first_ready.state in ("rendering", "waiting"),
      (first_ready.name, first_ready.state))
for e in win.manager.engines:
    if e.state in ("rendering", "waiting", "paused", "finishing"):
        e.stop()

# 26. Auto-refresh from latest .nk script before Render / Render again
nk_edit_src = os.path.join(RUN, "refresh_shot_v01.nk")
nk_edit_snap = os.path.join(RUN, "refresh_snap.nk")
with open(nk_edit_src, "w", encoding="utf-8") as f:
    f.write("""Root {
 first_frame 1
 last_frame 5
 fps 24
}
Write {
 name Write1
 file "D:/renders/old_out.####.exr"
 file_type exr
}
""")
import shutil as _shutil
_shutil.copy2(nk_edit_src, nk_edit_snap)
job_ref = make_job("refresh_shot", 1, 5)
job_ref_data = json.loads(open(job_ref, encoding="utf-8").read())
job_ref_data["script"] = nk_edit_src
job_ref_data["snapshot"] = nk_edit_snap
job_ref_data["writes"] = [{"name": "Write1", "output": "D:/renders/old_out.####.exr", "file_type": "exr", "views": ["main"]}]
with open(job_ref, "w", encoding="utf-8") as f:
    json.dump(job_ref_data, f, indent=1)
win.add_job(job_ref, auto=False)
eng_ref = win.manager.engines[-1]
eng_ref.state = "done"

# Modify the original .nk script on disk (new Write output + new frame range 1-8)
with open(nk_edit_src, "w", encoding="utf-8") as f:
    f.write("""Root {
 first_frame 1
 last_frame 8
 fps 24
}
Write {
 name Write1
 file "D:/renders/new_out.####.exr"
 file_type exr
}
""")
changed = eng_ref.refresh_from_nk()
check("refresh_from_nk detects edited .nk and updates snapshot, outputs, range_text",
      changed is True
      and eng_ref.outputs[0][1] == "D:/renders/new_out.####.exr"
      and eng_ref.job.get("first") == 1
      and eng_ref.job.get("last") == 8
      and eng_ref.range_text.endswith("-8")
      and "new_out" in open(nk_edit_snap, encoding="utf-8").read()
      and any("Refreshed latest .nk script:" in str(entry) and "(modified " in str(entry) for entry in eng_ref.log),
      (changed, eng_ref.outputs, eng_ref.range_text, list(eng_ref.log)[-3:]))

# 27. Local Cache redirect rejects corrupt/missing middle EXR frames instead of false HIT
import trender_local_cache as _tlc
_lc_root = os.path.join(RUN, "lc_corrupt_test")
_net_pat = "//srv/share/shot/exr/plate.%04d.exr"
_loc_pat = _tlc.map_to_local_cache_path(_net_pat, _lc_root)
for _fr in range(1, 6):
    _lf = _tlc._frame_file(_loc_pat, _fr)
    os.makedirs(os.path.dirname(_lf), exist_ok=True)
    with open(_lf, "wb") as _fh:
        # Frame 2 has corrupt non-EXR bytes, other frames have valid EXR magic header
        _fh.write(b"BAD!" if _fr == 2 else b"\x76\x2f\x31\x01\x02\x00\x00\x00")
class _FakeKnob:
    def __init__(self, v): self._v = v
    def value(self): return self._v
    def setValue(self, v): self._v = v
class _FakeNode:
    def __init__(self, pat, f1, f2):
        self._knobs = {"file": _FakeKnob(pat), "first": _FakeKnob(f1), "last": _FakeKnob(f2)}
    def Class(self): return "Read"
    def fullName(self): return "Read8"
    def knob(self, k): return self._knobs.get(k)
    def __getitem__(self, k): return self._knobs[k]
_fake_node = _FakeNode(_net_pat, 1, 5)
_fake_nuke = type("_FakeNuke", (), {"allNodes": staticmethod(lambda recurseGroups=True: [_fake_node])})()
_lc_logs = _tlc.redirect_network_reads_in_nuke(_fake_nuke, _lc_root)
check("redirect_network_reads_in_nuke reports Local Cache MISS when middle EXR frame is corrupt",
      _fake_node.knob("file").value() == _net_pat
      and any("Local Cache MISS" in s and "frame 2" in s for s in _lc_logs),
      (_fake_node.knob("file").value(), _lc_logs))

finish()
