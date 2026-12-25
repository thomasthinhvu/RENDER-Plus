# -*- coding: utf-8 -*-
"""Hardware Turbo Boost engine for TRender+.

Handles:
- NVIDIA GPU Power Limit control (up to VBIOS max, e.g. 600W) & Boost Clock lock via nvidia-smi
  with single UAC elevation helper and automatic Thermal Failsafe + restore on exit.
- Windows Power Plan switching (Ultimate Performance / High Performance), Core Unparking,
  PCIe ASPM disable, and 1ms Multimedia Timer Resolution (winmm.timeBeginPeriod).
- Optional MSI Afterburner profile switching (when installed).
- Active network adapter link-speed inspection (warns if rendering over 1 Gbps link).
"""

import ctypes
import glob
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import urllib.request
from pathlib import Path

import trender_paths

_TASK_NAME = "TRenderPlus_Turbo"

_STATE = {
    "active": False,
    "orig_power_plan": None,
    "orig_gpu_limit": None,
    "timer_active": False,
    "thermal_tripped": False,
}
_LOCK = threading.Lock()


def _hidden_kwargs():
    if sys.platform == "win32":
        si = subprocess.STARTUPINFO()
        si.dwFlags |= getattr(subprocess, "STARTF_USESHOWWINDOW", 1)
        si.wShowWindow = 0
        return {
            "creationflags": getattr(subprocess, "CREATE_NO_WINDOW", 0x08000000),
            "startupinfo": si,
        }
    return {}


def query_nvidia_power_info():
    """Return dict(name, draw_w, limit_w, default_w, min_w, max_w, temp_c, pstate) or None."""
    if not shutil.which("nvidia-smi"):
        return None
    try:
        out = subprocess.check_output(
            [
                "nvidia-smi",
                "--query-gpu=name,power.draw,power.limit,power.default_limit,power.min_limit,power.max_limit,temperature.gpu,pstate",
                "--format=csv,noheader,nounits",
            ],
            stderr=subprocess.DEVNULL,
            timeout=5,
            **_hidden_kwargs(),
        )
        line = out.decode("utf-8", errors="replace").strip().splitlines()[0]
        parts = [p.strip() for p in line.split(",")]
        if len(parts) < 8:
            return None
        return {
            "name": parts[0],
            "draw_w": float(parts[1]),
            "limit_w": float(parts[2]),
            "default_w": float(parts[3]),
            "min_w": float(parts[4]),
            "max_w": float(parts[5]),
            "temp_c": float(parts[6]),
            "pstate": parts[7],
        }
    except Exception:
        return None


def clamp_gpu_power_limit(target_w, info):
    """Clamp requested watts safely within [min_w, max_w] of the GPU VBIOS."""
    if not info:
        return int(target_w)
    lo = int(info.get("min_w") or 100)
    hi = int(info.get("max_w") or target_w)
    return max(lo, min(hi, int(target_w)))


def is_admin():
    if sys.platform != "win32":
        return os.geteuid() == 0 if hasattr(os, "geteuid") else False
    try:
        return bool(ctypes.windll.shell32.IsUserAnAdmin())
    except Exception:
        return False


def ensure_admin_privileges(argv=None):
    """Re-launch the current process as Administrator (Windows) or root (macOS/Linux) if not already elevated.
    Returns True if an elevated child process was launched (caller should exit 0), False otherwise.
    Skipped automatically during automated tests or when --no-elevate is passed.
    """
    args = list(argv if argv is not None else sys.argv)
    if os.environ.get("TRENDER_TEST_RUN") or os.environ.get("TRENDER_NO_ELEVATE") == "1":
        return False
    if "--no-elevate" in args or "--exit-when-done" in args:
        return False
    if is_admin():
        return False

    script = os.path.abspath(args[0]) if args else ""
    rest = [a for a in args[1:] if a != "--no-elevate"] + ["--no-elevate"]

    if sys.platform == "win32":
        exe = sys.executable
        if exe.lower().endswith("python.exe"):
            pyw = exe[:-10] + "pythonw.exe"
            if os.path.isfile(pyw):
                exe = pyw
        params = subprocess.list2cmdline(([script] if script else []) + rest)
        try:
            rc = ctypes.windll.shell32.ShellExecuteW(None, "runas", exe, params, os.getcwd(), 1)
            return int(rc) > 32
        except Exception:
            return False

    if sys.platform == "darwin":
        import shlex
        cmd_str = " ".join(shlex.quote(x) for x in ([sys.executable, script] if script else [sys.executable]) + rest)
        osa_cmd = 'do shell script %s with administrator privileges' % (
            '"nohup " & quoted form of %s & " >/dev/null 2>&1 &"' % ('"' + cmd_str.replace('"', '\\"') + '"')
        )
        try:
            r = subprocess.run(["osascript", "-e", osa_cmd], timeout=60)
            return r.returncode == 0
        except Exception:
            return False

    cmd_parts = ([sys.executable, script] if script else [sys.executable]) + rest
    if (os.environ.get("DISPLAY") or os.environ.get("WAYLAND_DISPLAY")) and shutil.which("pkexec"):
        env_args = ["env"]
        for k in ("DISPLAY", "WAYLAND_DISPLAY", "XAUTHORITY", "XDG_RUNTIME_DIR", "QT_QPA_PLATFORM", "HOME"):
            v = os.environ.get(k)
            if v:
                env_args.append("%s=%s" % (k, v))
        try:
            subprocess.Popen(["pkexec"] + env_args + cmd_parts)
            return True
        except Exception:
            return False
    if sys.stdin.isatty() and shutil.which("sudo"):
        try:
            subprocess.Popen(["sudo", "-E"] + cmd_parts)
            return True
        except Exception:
            return False
    return False


def _run_elevated_commands(commands):
    """Execute one or more shell commands in a single UAC-elevated batch on Windows."""
    if not commands:
        return True
    if sys.platform != "win32":
        return False
    joined = " & ".join(commands)
    if is_admin():
        try:
            subprocess.run(["cmd", "/c", joined], timeout=15, **_hidden_kwargs())
            return True
        except Exception:
            return False
    try:
        fd, bat_path = tempfile.mkstemp(prefix="trd_turbo_", suffix=".bat")
        os.close(fd)
        Path(bat_path).write_text("@echo off\r\n" + "\r\n".join(commands) + "\r\n", encoding="utf-8")

        import ctypes.wintypes

        class _SHELLEXECUTEINFO(ctypes.Structure):
            _fields_ = [
                ("cbSize", ctypes.wintypes.DWORD),
                ("fMask", ctypes.wintypes.ULONG),
                ("hwnd", ctypes.wintypes.HWND),
                ("lpVerb", ctypes.wintypes.LPCWSTR),
                ("lpFile", ctypes.wintypes.LPCWSTR),
                ("lpParameters", ctypes.wintypes.LPCWSTR),
                ("lpDirectory", ctypes.wintypes.LPCWSTR),
                ("nShow", ctypes.c_int),
                ("hInstApp", ctypes.wintypes.HINSTANCE),
                ("lpIDList", ctypes.c_void_p),
                ("lpClass", ctypes.wintypes.LPCWSTR),
                ("hkeyClass", ctypes.wintypes.HKEY),
                ("dwHotKey", ctypes.wintypes.DWORD),
                ("hIcon", ctypes.wintypes.HANDLE),
                ("hProcess", ctypes.wintypes.HANDLE),
            ]

        sei = _SHELLEXECUTEINFO()
        sei.cbSize = ctypes.sizeof(_SHELLEXECUTEINFO)
        sei.fMask = 0x00000040  # SEE_MASK_NOCLOSEPROCESS
        sei.hwnd = None
        sei.lpVerb = "runas"
        sei.lpFile = "cmd.exe"
        sei.lpParameters = '/c "%s"' % bat_path
        sei.lpDirectory = None
        sei.nShow = 0  # SW_HIDE
        if not ctypes.windll.shell32.ShellExecuteExW(ctypes.byref(sei)):
            return False
        exit_code = ctypes.wintypes.DWORD(1)
        if sei.hProcess:
            ctypes.windll.kernel32.WaitForSingleObject(sei.hProcess, 30000)
            ctypes.windll.kernel32.GetExitCodeProcess(sei.hProcess, ctypes.byref(exit_code))
            ctypes.windll.kernel32.CloseHandle(sei.hProcess)
        try:
            os.remove(bat_path)
        except OSError:
            pass
        return exit_code.value == 0
    except Exception:
        return False


# ----------------------------------------------------------------------
# Windows Power Plan & Timer Resolution
# ----------------------------------------------------------------------
def get_active_power_plan():
    if sys.platform != "win32":
        return None
    try:
        out = subprocess.check_output(["powercfg", "/getactivescheme"], timeout=5, **_hidden_kwargs())
        m = re.search(r"([0-9a-fA-F]{8}-[0-9a-fA-F-]{27})\s*\(([^)]+)\)", out.decode("utf-8", errors="replace"))
        if m:
            return {"guid": m.group(1), "name": m.group(2).strip()}
    except Exception:
        pass
    return None


def _find_or_create_ultimate_plan():
    if sys.platform != "win32":
        return None
    try:
        out = subprocess.check_output(["powercfg", "/list"], timeout=5, **_hidden_kwargs()).decode("utf-8", errors="replace")
        for line in out.splitlines():
            if "Ultimate Performance" in line:
                m = re.search(r"([0-9a-fA-F]{8}-[0-9a-fA-F-]{27})", line)
                if m:
                    return m.group(1)
        # Duplicate Windows built-in Ultimate Performance scheme
        dup = subprocess.check_output(
            ["powercfg", "-duplicatescheme", "e9a42b02-d5df-448d-aa00-03f14749eb61"],
            stderr=subprocess.DEVNULL,
            timeout=5,
            **_hidden_kwargs(),
        ).decode("utf-8", errors="replace")
        m = re.search(r"([0-9a-fA-F]{8}-[0-9a-fA-F-]{27})", dup)
        if m:
            return m.group(1)
        # Fallback to High Performance
        for line in out.splitlines():
            if "High performance" in line:
                m = re.search(r"([0-9a-fA-F]{8}-[0-9a-fA-F-]{27})", line)
                if m:
                    return m.group(1)
    except Exception:
        pass
    return None


def _set_timer_resolution(enable):
    if sys.platform != "win32":
        return
    try:
        winmm = ctypes.WinDLL("winmm")
        if enable and not _STATE["timer_active"]:
            winmm.timeBeginPeriod(1)
            _STATE["timer_active"] = True
        elif not enable and _STATE["timer_active"]:
            winmm.timeEndPeriod(1)
            _STATE["timer_active"] = False
    except Exception:
        pass


def find_afterburner_exe():
    if sys.platform != "win32":
        return ""
    for p in (
        r"C:\Program Files (x86)\MSI Afterburner\MSIAfterburner.exe",
        r"C:\Program Files\MSI Afterburner\MSIAfterburner.exe",
    ):
        if os.path.isfile(p):
            return p
    return ""


def apply_afterburner_profile(profile_num):
    exe = find_afterburner_exe()
    if not exe or not profile_num:
        return False
    try:
        subprocess.Popen([exe, "-Profile%d" % int(profile_num)], **_hidden_kwargs())
        return True
    except Exception:
        return False


def active_network_link_mbps():
    """Return slowest active physical Ethernet/Wi-Fi link speed in Mbps, or None."""
    if sys.platform != "win32":
        return None
    try:
        cmd = (
            "Get-NetAdapter | Where-Object {$_.Status -eq 'Up' -and $_.Virtual -eq $false} "
            "| Select-Object Name,LinkSpeed | ConvertTo-Json -Compress"
        )
        out = subprocess.check_output(["powershell", "-NoProfile", "-Command", cmd], timeout=4, **_hidden_kwargs())
        text = out.decode("utf-8", errors="replace").strip()
        if not text:
            return None
        import json
        rows = json.loads(text)
        if isinstance(rows, dict):
            rows = [rows]
        speeds = []
        for r in rows:
            ls = str(r.get("LinkSpeed") or "")
            m = re.search(r"([\d.]+)\s*(Gbps|Mbps)", ls, re.I)
            if m:
                val = float(m.group(1))
                if m.group(2).lower() == "gbps":
                    val *= 1000.0
                speeds.append((str(r.get("Name") or ""), val))
        return speeds
    except Exception:
        return None


# ----------------------------------------------------------------------
# Split-Privilege Elevated Turbo Helper Client & 1-Click Logon Task
# ----------------------------------------------------------------------
def _helper_state_path():
    return str(trender_paths.settings_dir() / "turbo_helper.json")


def _read_helper_state():
    path = _helper_state_path()
    if not os.path.isfile(path):
        return None
    try:
        with open(path, "rb") as fh:
            data = json.loads(fh.read().decode("utf-8", errors="replace"))
        if isinstance(data, dict) and data.get("port") and data.get("token"):
            return data
    except Exception:
        pass
    return None


def _helper_request(method, endpoint, payload=None, timeout=2.5, state=None):
    st = state or _read_helper_state()
    if not st:
        return None
    url = "http://127.0.0.1:%d%s" % (int(st["port"]), endpoint)
    headers = {"Authorization": "Bearer %s" % st["token"]}
    data = None
    if payload is not None:
        data = json.dumps(payload).encode("utf-8")
        headers["Content-Type"] = "application/json"
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    req = urllib.request.Request(url, data=data, headers=headers, method=method)
    try:
        with opener.open(req, timeout=timeout) as resp:
            raw = resp.read().decode("utf-8", errors="replace")
            return json.loads(raw) if raw.strip() else {}
    except Exception:
        return None


def helper_status():
    """Return dict(connected, admin, persistent, pid) for the elevated Turbo Helper."""
    st = _read_helper_state()
    if not st:
        return {"connected": False, "admin": False, "persistent": False, "pid": 0}
    pong = _helper_request("GET", "/ping", timeout=1.0, state=st)
    if pong and pong.get("ok"):
        return {
            "connected": True,
            "admin": bool(pong.get("admin", False)),
            "persistent": bool(pong.get("persistent", False)),
            "pid": int(pong.get("pid") or 0),
        }
    return {"connected": False, "admin": False, "persistent": False, "pid": 0}


def _helper_python_exe():
    exe = sys.executable
    if sys.platform == "win32" and exe.lower().endswith("python.exe"):
        pyw = exe[:-10] + "pythonw.exe"
        if os.path.isfile(pyw):
            return pyw
    return exe


def _launch_helper_elevated(persistent=False):
    helper_py = str(Path(__file__).resolve().parent / "trender_turbo_helper.py")
    if not os.path.isfile(helper_py):
        return False
    state_file = _helper_state_path()
    exe = _helper_python_exe()
    args = [helper_py, "--state-file", state_file]
    if persistent:
        args.append("--persistent")
    else:
        args.extend(["--parent-pid", str(os.getpid())])

    if is_admin():
        try:
            subprocess.Popen([exe] + args, **_hidden_kwargs())
            return True
        except Exception:
            return False

    if sys.platform == "win32":
        params = subprocess.list2cmdline(args)
        try:
            rc = ctypes.windll.shell32.ShellExecuteW(None, "runas", exe, params, os.getcwd(), 0)
            return int(rc) > 32
        except Exception:
            return False

    if sys.platform == "darwin":
        import shlex
        cmd_str = " ".join(shlex.quote(x) for x in [exe] + args)
        osa_cmd = 'do shell script %s with administrator privileges' % (
            '"nohup " & quoted form of %s & " >/dev/null 2>&1 &"' % ('"' + cmd_str.replace('"', '\\"') + '"')
        )
        try:
            r = subprocess.run(["osascript", "-e", osa_cmd], timeout=60)
            return r.returncode == 0
        except Exception:
            return False

    if (os.environ.get("DISPLAY") or os.environ.get("WAYLAND_DISPLAY")) and shutil.which("pkexec"):
        try:
            subprocess.Popen(["pkexec", exe] + args)
            return True
        except Exception:
            return False
    return False


def _ensure_turbo_helper():
    """Ensure elevated trender_turbo_helper.py is running and reachable on 127.0.0.1."""
    st = helper_status()
    if st["connected"] and st["admin"]:
        return True
    if os.environ.get("TRENDER_TEST_RUN"):
        return False

    # If a persistent logon Scheduled Task exists, try starting it silently with zero UAC!
    if sys.platform == "win32" and is_logon_turbo_task_installed():
        try:
            subprocess.run(["schtasks", "/Run", "/TN", _TASK_NAME], timeout=5, **_hidden_kwargs())
            for _ in range(25):
                time.sleep(0.2)
                st = helper_status()
                if st["connected"] and st["admin"]:
                    return True
        except Exception:
            pass

    if not _launch_helper_elevated(persistent=False):
        return False
    for _ in range(30):
        time.sleep(0.2)
        st = helper_status()
        if st["connected"] and st["admin"]:
            return True
    return False


def shutdown_turbo_helper():
    """Shut down per-session Turbo Helper (leaves persistent logon helper running)."""
    st = helper_status()
    if st["connected"] and not st["persistent"]:
        _helper_request("POST", "/shutdown", {}, timeout=1.5)


def is_logon_turbo_task_installed():
    if sys.platform != "win32":
        return False
    try:
        r = subprocess.run(["schtasks", "/Query", "/TN", _TASK_NAME], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=5, **_hidden_kwargs())
        return r.returncode == 0
    except Exception:
        return False


def install_logon_turbo_task():
    """Create a Windows Scheduled Task (AtLogOn, Highest) for trender_turbo_helper.py (1 UAC prompt once)."""
    if sys.platform != "win32":
        return False
    helper_py = str(Path(__file__).resolve().parent / "trender_turbo_helper.py")
    exe = _helper_python_exe()
    args = '"%s" --state-file "%s" --persistent' % (helper_py, _helper_state_path())

    def _xml_esc(s):
        return (
            str(s)
            .replace("&", "&amp;")
            .replace("<", "&lt;")
            .replace(">", "&gt;")
            .replace('"', "&quot;")
        )

    user_id = os.environ.get("USERDOMAIN", "") + "\\" + os.environ.get("USERNAME", "") if os.environ.get("USERNAME") else ""
    principal_user = ("      <UserId>%s</UserId>\n" % _xml_esc(user_id)) if user_id else ""
    xml_body = (
        '<?xml version="1.0" encoding="UTF-16"?>\n'
        '<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">\n'
        '  <Triggers>\n'
        '    <LogonTrigger>\n'
        '      <Enabled>true</Enabled>\n'
        '    </LogonTrigger>\n'
        '  </Triggers>\n'
        '  <Principals>\n'
        '    <Principal id="Author">\n'
        + principal_user +
        '      <LogonType>InteractiveToken</LogonType>\n'
        '      <RunLevel>HighestAvailable</RunLevel>\n'
        '    </Principal>\n'
        '  </Principals>\n'
        '  <Settings>\n'
        '    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>\n'
        '    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>\n'
        '    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>\n'
        '    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>\n'
        '    <Enabled>true</Enabled>\n'
        '  </Settings>\n'
        '  <Actions Context="Author">\n'
        '    <Exec>\n'
        '      <Command>%s</Command>\n'
        '      <Arguments>%s</Arguments>\n'
        '    </Exec>\n'
        '  </Actions>\n'
        '</Task>\n'
    ) % (_xml_esc(exe), _xml_esc(args))

    fd, xml_path = tempfile.mkstemp(prefix="trd_task_", suffix=".xml")
    os.close(fd)
    try:
        with open(xml_path, "wb") as fh:
            fh.write(xml_body.encode("utf-16"))
        cmd_create = 'schtasks /Create /TN "%s" /XML "%s" /F' % (_TASK_NAME, xml_path)
        cmd_run = 'schtasks /Run /TN "%s"' % _TASK_NAME
        if not _run_elevated_commands([cmd_create, cmd_run]):
            return False
    finally:
        try:
            os.remove(xml_path)
        except OSError:
            pass

    for _ in range(25):
        time.sleep(0.2)
        if helper_status()["connected"]:
            return True
    return is_logon_turbo_task_installed()


def uninstall_logon_turbo_task():
    if sys.platform != "win32":
        return False
    st = _read_helper_state()
    if st and st.get("persistent"):
        _helper_request("POST", "/shutdown", {}, timeout=1.0, state=st)
    return _run_elevated_commands(['schtasks /Delete /TN "%s" /F' % _TASK_NAME])


# ----------------------------------------------------------------------
# Turbo Lifecycle: Activate / Thermal Check / Restore
# ----------------------------------------------------------------------
def activate_turbo(settings, on_note=None):
    """Enable Hardware Turbo Boost (Power Plan, 1ms Timer, GPU Power Limit, Boost Clocks, Afterburner)."""
    cfg = settings or {}
    if not cfg.get("turbo_enabled", False):
        return False

    with _LOCK:
        if _STATE["active"]:
            return True
        _STATE["active"] = True
        _STATE["thermal_tripped"] = False

        notes = []
        # 1. Windows Power Plan + Core Unpark + PCIe ASPM off (does not need UAC)
        if sys.platform == "win32" and cfg.get("turbo_power_plan", True):
            cur = get_active_power_plan()
            if cur:
                _STATE["orig_power_plan"] = cur["guid"]
            ult = _find_or_create_ultimate_plan()
            if ult:
                try:
                    subprocess.run(["powercfg", "/setactive", ult], timeout=5, **_hidden_kwargs())
                    # Unpark 100% cores & disable PCIe link state power saving on active scheme
                    subprocess.run(["powercfg", "/setacvalueindex", ult, "SUB_PROCESSOR", "CPMINCORES", "100"], timeout=5, **_hidden_kwargs())
                    subprocess.run(["powercfg", "/setacvalueindex", ult, "SUB_PCIEXPRESS", "ASPM", "0"], timeout=5, **_hidden_kwargs())
                    subprocess.run(["powercfg", "/setactive", ult], timeout=5, **_hidden_kwargs())
                    notes.append("Ultimate Performance + 100% Unparked Cores")
                except Exception:
                    pass

        # 2. 1ms OS Timer Resolution
        _set_timer_resolution(True)

        # 3. NVIDIA GPU Power Limit (e.g. 600W) & Boost Clock lock (via elevated helper)
        target_w = int(cfg.get("turbo_gpu_power", 600) or 0)
        lock_clk = bool(cfg.get("turbo_gpu_lock_clock", False))
        nvsmi = shutil.which("nvidia-smi")
        if nvsmi and target_w > 0:
            info = query_nvidia_power_info()
            if info:
                _STATE["orig_gpu_limit"] = int(round(info["limit_w"]))
                clamped = clamp_gpu_power_limit(target_w, info)
                need_pl = abs(clamped - info["limit_w"]) >= 1
                if need_pl or lock_clk:
                    applied = False
                    if _ensure_turbo_helper():
                        resp = _helper_request("POST", "/gpu-turbo", {"power_w": clamped if need_pl else 0, "lock_clock": lock_clk}, timeout=8.0)
                        applied = bool(resp and resp.get("ok"))
                    if not applied:
                        cmds = []
                        if need_pl:
                            cmds.append('"%s" -pl %d' % (nvsmi, clamped))
                        if lock_clk:
                            cmds.append('"%s" -lgc 210,3150' % nvsmi)
                        applied = _run_elevated_commands(cmds)
                    if applied:
                        if need_pl:
                            notes.append("GPU Power Limit -> %d W" % clamped)
                        if lock_clk:
                            notes.append("GPU Boost Clocks Locked")
                    else:
                        notes.append("GPU Power Limit elevation declined/failed")

        # 4. Optional MSI Afterburner OC profile
        ab_prof = int(cfg.get("turbo_afterburner_render_profile", 0) or 0)
        if ab_prof > 0 and apply_afterburner_profile(ab_prof):
            notes.append("Afterburner Profile %d" % ab_prof)

        if on_note and notes:
            on_note("Hardware Turbo active: " + ", ".join(notes), "ok")
        return True


def check_thermal_failsafe(settings, on_note=None):
    """If GPU temperature >= cutoff (default 83 C), immediately revert GPU Power Limit to default."""
    with _LOCK:
        if not _STATE["active"] or _STATE["thermal_tripped"]:
            return False
        cutoff = float((settings or {}).get("turbo_thermal_cutoff", 83) or 83)
        info = query_nvidia_power_info()
        if not info or info["temp_c"] < cutoff:
            return False
        _STATE["thermal_tripped"] = True
        nvsmi = shutil.which("nvidia-smi")
        default_w = int(round(info["default_w"]))
        reverted = False
        if helper_status()["connected"]:
            resp = _helper_request("POST", "/gpu-restore", {"power_w": default_w}, timeout=8.0)
            reverted = bool(resp and resp.get("ok"))
        if not reverted and nvsmi:
            _run_elevated_commands(['"%s" -pl %d' % (nvsmi, default_w), '"%s" -rgc' % nvsmi])
        if on_note:
            on_note(
                "!! GPU Thermal Failsafe (%.0f C >= %.0f C): reverted GPU Power Limit to %d W"
                % (info["temp_c"], cutoff, default_w),
                "warn",
            )
        return True


def restore_turbo(settings=None, on_note=None):
    """Restore original Power Plan, Timer Resolution, GPU Power Limit & Afterburner idle profile."""
    cfg = settings or {}
    with _LOCK:
        if not _STATE["active"]:
            return False
        _STATE["active"] = False
        _set_timer_resolution(False)

        if sys.platform == "win32" and _STATE["orig_power_plan"]:
            try:
                subprocess.run(["powercfg", "/setactive", _STATE["orig_power_plan"]], timeout=5, **_hidden_kwargs())
            except Exception:
                pass
            _STATE["orig_power_plan"] = None

        nvsmi = shutil.which("nvidia-smi")
        orig_pl = _STATE["orig_gpu_limit"]
        _STATE["orig_gpu_limit"] = None
        if nvsmi and (orig_pl or cfg.get("turbo_gpu_lock_clock", False)):
            reverted = False
            if helper_status()["connected"]:
                resp = _helper_request("POST", "/gpu-restore", {"power_w": int(orig_pl or 0)}, timeout=8.0)
                reverted = bool(resp and resp.get("ok"))
            if not reverted:
                cmds = []
                if orig_pl:
                    cmds.append('"%s" -pl %d' % (nvsmi, int(orig_pl)))
                if cfg.get("turbo_gpu_lock_clock", False):
                    cmds.append('"%s" -rgc' % nvsmi)
                if cmds:
                    _run_elevated_commands(cmds)

        ab_idle = int(cfg.get("turbo_afterburner_idle_profile", 0) or 0)
        if ab_idle > 0:
            apply_afterburner_profile(ab_idle)

        if on_note:
            on_note("Hardware Turbo restored to idle defaults.", "ev")
        return True
