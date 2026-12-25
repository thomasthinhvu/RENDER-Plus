# -*- coding: utf-8 -*-
"""3-tier Live Nuke Hook for TRender+:
1. Tier 1 (Live Bridge): HTTP/JSON bridge server running inside Nuke GUI.
   Reads live Write nodes (even unsaved), clears Nuke cache, and inserts Read nodes into DAG.
2. Tier 2 (Zero-Install OS Fallback): Scans running Nuke* GUI processes, window titles,
   command lines, and ~/.nuke/recent_files -> parses .nk (or newer .autosave) via trender_nk_parser.
3. Tier 3 (1-Click Hook Installer): Installs/uninstalls nuke.pluginAddPath(...) in ~/.nuke/init.py.
"""

import json
import os
import re
import shlex
import shutil
import subprocess
import sys
import threading

try:
    import urllib.request as _urllib_request
    from http.server import BaseHTTPRequestHandler, HTTPServer
    from socketserver import ThreadingMixIn
except ImportError:
    import urllib2 as _urllib_request
    from BaseHTTPServer import BaseHTTPRequestHandler, HTTPServer
    from SocketServer import ThreadingMixIn

# Keep module attribute name urllib.request-compatible via _urllib_request if used directly

import trender_nk_parser
import trender_paths

_TITLE_NK_RE = re.compile(r"([^\s\\/:*?\"<>|]+\.nk(?:nc|ind)?)\b", re.IGNORECASE)
_MARKER_START = "# >>> TRender+ >>>"
_MARKER_END = "# <<< TRender+ <<<"

_NUKE_BRIDGE_SERVER = None


class _ThreadingHTTPServer(ThreadingMixIn, HTTPServer):
    daemon_threads = True
    allow_reuse_address = True


def _bridge_dir():
    return str(trender_paths.live_bridge_dir())


def _makedirs_exist_ok(d):
    if not d or os.path.isdir(d):
        return
    try:
        os.makedirs(d)
    except OSError:
        if not os.path.isdir(d):
            raise


def _replace_file(src, dst):
    if hasattr(os, "replace"):
        os.replace(src, dst)
        return
    try:
        if os.path.exists(dst):
            os.remove(dst)
    except OSError:
        pass
    os.rename(src, dst)


def _ensure_bridge_dir():
    d = _bridge_dir()
    _makedirs_exist_ok(d)
    return d


def _write_json_file(path, data):
    _ensure_bridge_dir()
    tmp = path + ".tmp"
    with open(tmp, "wb") as fh:
        fh.write(json.dumps(data, indent=2, ensure_ascii=False).encode("utf-8"))
    _replace_file(tmp, path)


def _read_json_file(path):
    if not os.path.isfile(path):
        return None
    try:
        with open(path, "rb") as fh:
            return json.loads(fh.read().decode("utf-8", errors="replace"))
    except Exception:
        return None


def _http_get_json(url, timeout=1.5):
    opener = _urllib_request.build_opener(_urllib_request.ProxyHandler({}))
    req = _urllib_request.Request(url)
    resp = opener.open(req, timeout=timeout)
    try:
        raw = resp.read().decode("utf-8", errors="replace")
        return json.loads(raw) if raw.strip() else {}
    finally:
        resp.close()


def _http_post_json(url, payload, timeout=2.0):
    opener = _urllib_request.build_opener(_urllib_request.ProxyHandler({}))
    data = json.dumps(payload).encode("utf-8")
    req = _urllib_request.Request(url, data=data, headers={"Content-Type": "application/json"})
    resp = opener.open(req, timeout=timeout)
    try:
        raw = resp.read().decode("utf-8", errors="replace")
        return json.loads(raw) if raw.strip() else {}
    finally:
        resp.close()


# ----------------------------------------------------------------------
# Tier 1: Nuke-side Live Bridge Server
# ----------------------------------------------------------------------
def _collect_live_nuke_payload():
    """Collect active script metadata and Write-like nodes inside Nuke main thread."""
    import nuke
    import TRender_NukeIntegration as jni

    try:
        raw_name = nuke.root().name() or ""
    except Exception:
        raw_name = ""
    script_path = "" if (not raw_name or raw_name == "Root") else raw_name.replace("\\", "/")

    try:
        modified = bool(nuke.root().modified())
    except Exception:
        modified = False

    root = nuke.root()
    first_frame = int(root["first_frame"].value())
    last_frame = int(root["last_frame"].value())
    fps = float(root["fps"].value())
    try:
        fmt = root.format()
        format_text = "%dx%d %s" % (fmt.width(), fmt.height(), fmt.name() or "")
    except Exception:
        format_text = ""

    views = list(nuke.views()) if hasattr(nuke, "views") else ["main"]

    try:
        all_nodes = nuke.allNodes(recurseGroups=True)
    except TypeError:
        all_nodes = nuke.allNodes()

    selected_names = set()
    try:
        for sn in nuke.selectedNodes():
            if sn.Class() in jni.WRITE_CLASSES:
                selected_names.add(sn.fullName())
    except Exception:
        pass

    write_nodes = []
    for node in all_nodes:
        if node.Class() not in jni.WRITE_CLASSES:
            continue
        if jni._is_disabled(node):
            continue
        info = jni._write_info(node)
        if not info.get("output"):
            continue
        info["class"] = node.Class()
        info["disabled"] = False
        info["file"] = info["output"]
        if info.get("limit"):
            info["first"], info["last"] = info["limit"][0], info["limit"][1]
        else:
            info["first"], info["last"] = first_frame, last_frame
        write_nodes.append(info)

    write_nodes.sort(key=lambda item: item["name"].lower())

    return {
        "source": "bridge",
        "pid": os.getpid(),
        "nuke_version": getattr(nuke, "NUKE_VERSION_STRING", ""),
        "nuke_exe": jni._nuke_executable(),
        "nuke_mode": jni._nuke_mode(),
        "script_path": script_path,
        "modified": modified,
        "used_autosave": False,
        "first_frame": first_frame,
        "last_frame": last_frame,
        "fps": fps,
        "format": format_text,
        "views": views,
        "selected_writes": sorted(selected_names),
        "write_nodes": write_nodes,
    }


def _insert_read_in_nuke_main(file_path, first_frame, last_frame):
    import nuke
    if not file_path:
        return False
    clean_path = str(file_path).replace("\\", "/")
    read = nuke.nodes.Read()
    read["file"].setValue(clean_path)
    for k in ("first", "origfirst"):
        if k in read.knobs():
            read[k].setValue(int(first_frame))
    for k in ("last", "origlast"):
        if k in read.knobs():
            read[k].setValue(int(last_frame))
    return True


def _save_temp_snapshot_in_nuke(dest_path):
    """Save current DAG (including unsaved edits) to dest_path without changing root.name()."""
    import nuke
    if hasattr(nuke, "scriptSaveToTemp"):
        nuke.scriptSaveToTemp(dest_path)
        return os.path.isfile(dest_path)
    raw = nuke.root().name() or ""
    if raw and raw != "Root" and os.path.isfile(raw):
        shutil.copy2(raw, dest_path)
        return True
    return False


def start_nuke_bridge_server():
    """Start background HTTP bridge inside running Nuke GUI session."""
    global _NUKE_BRIDGE_SERVER
    if _NUKE_BRIDGE_SERVER is not None:
        return _NUKE_BRIDGE_SERVER
    try:
        import nuke
        import TRender_NukeIntegration as jni
    except ImportError:
        return None
    if not getattr(nuke, "GUI", True):
        return None

    class _NukeHandler(BaseHTTPRequestHandler):
        def log_message(self, fmt, *args):
            return

        def _send_json(self, status, obj):
            body = json.dumps(obj).encode("utf-8")
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def do_GET(self):
            if self.path == "/ping":
                try:
                    raw_name = nuke.executeInMainThreadWithResult(lambda: nuke.root().name() or "")
                    mod = nuke.executeInMainThreadWithResult(lambda: bool(nuke.root().modified()))
                except Exception:
                    raw_name, mod = "", False
                script = "" if (not raw_name or raw_name == "Root") else raw_name.replace("\\", "/")
                self._send_json(200, {
                    "ok": True,
                    "pid": os.getpid(),
                    "script_path": script,
                    "modified": mod,
                    "nuke_version": getattr(nuke, "NUKE_VERSION_STRING", ""),
                })
                return

            if self.path == "/active-script":
                try:
                    payload = nuke.executeInMainThreadWithResult(_collect_live_nuke_payload)
                    self._send_json(200, payload)
                except Exception as exc:
                    self._send_json(500, {"error": str(exc)})
                return

            self._send_json(404, {"error": "Not found"})

        def do_POST(self):
            length = int(self.headers.get("Content-Length", "0") or 0)
            raw = self.rfile.read(length) if length > 0 else b"{}"
            try:
                body = json.loads(raw.decode("utf-8", errors="replace"))
            except Exception as exc:
                self._send_json(400, {"error": str(exc)})
                return

            if self.path == "/clear-cache":
                try:
                    nuke.executeInMainThread(jni._clear_cache)
                    self._send_json(200, {"ok": True})
                except Exception as exc:
                    self._send_json(500, {"error": str(exc)})
                return

            if self.path == "/insert-read":
                try:
                    ok = nuke.executeInMainThreadWithResult(
                        _insert_read_in_nuke_main,
                        args=(body.get("file", ""), body.get("first", 1), body.get("last", 100)),
                    )
                    self._send_json(200, {"ok": bool(ok)})
                except Exception as exc:
                    self._send_json(500, {"error": str(exc)})
                return

            if self.path == "/save-snapshot":
                try:
                    dest = body.get("dest", "")
                    ok = nuke.executeInMainThreadWithResult(_save_temp_snapshot_in_nuke, args=(dest,))
                    self._send_json(200, {"ok": bool(ok)})
                except Exception as exc:
                    self._send_json(500, {"error": str(exc)})
                return

            self._send_json(404, {"error": "Not found"})

    server = _ThreadingHTTPServer(("127.0.0.1", 0), _NukeHandler)
    port = server.server_address[1]
    reg_path = os.path.join(_ensure_bridge_dir(), "nuke_%d.json" % os.getpid())
    _write_json_file(reg_path, {
        "pid": os.getpid(),
        "port": port,
        "nuke_version": getattr(nuke, "NUKE_VERSION_STRING", ""),
        "executable": getattr(nuke, "EXE_PATH", ""),
    })
    thread = threading.Thread(target=server.serve_forever, name="JKRenderPlusBridge", daemon=True)
    thread.start()
    _NUKE_BRIDGE_SERVER = (server, reg_path, port)
    return _NUKE_BRIDGE_SERVER


def stop_nuke_bridge_server():
    global _NUKE_BRIDGE_SERVER
    if _NUKE_BRIDGE_SERVER is None:
        return
    server, reg_path, _ = _NUKE_BRIDGE_SERVER
    _NUKE_BRIDGE_SERVER = None
    try:
        server.shutdown()
        server.server_close()
    except Exception:
        pass
    try:
        if os.path.isfile(reg_path):
            os.remove(reg_path)
    except OSError:
        pass


# ----------------------------------------------------------------------
# Tier 2: Zero-Install OS Fallback (Process + Window Title + recent_files)
# ----------------------------------------------------------------------
def parse_nk_filename_from_title(title):
    """Extract (nk_filename, is_modified) from a Nuke window title."""
    if not title:
        return "", False
    lower = title.lower()
    modified = ("[modified]" in lower) or ("*" in title)
    cleaned = re.sub(r"\[modified\]", " ", title, flags=re.IGNORECASE).replace("*", " ").strip()
    m = _TITLE_NK_RE.search(cleaned)
    if not m:
        return "", modified
    return m.group(1).strip(), modified


def extract_nk_path_from_cmdline(cmdline):
    """Extract an existing .nk/.nknc/.nkind file path from a Nuke process command line."""
    if not cmdline:
        return ""
    try:
        tokens = shlex.split(cmdline, posix=(sys.platform != "win32"))
    except Exception:
        tokens = cmdline.split()
    for tok in tokens[1:]:
        clean = tok.strip('"').strip("'")
        if clean.lower().endswith(trender_nk_parser.SCRIPT_EXTS) and os.path.isfile(clean):
            return clean.replace("\\", "/")
    return ""


def read_nuke_recent_files(recent_path=None):
    """Read ~/.nuke/recent_files and return script paths (most recent first)."""
    if recent_path is None:
        recent_path = str(trender_paths.nuke_user_dir() / "recent_files")
    if not os.path.isfile(recent_path):
        return []
    paths = []
    try:
        with open(recent_path, "rb") as fh:
            lines = fh.read().decode("utf-8", errors="replace").splitlines()
    except Exception:
        return []
    for line in lines:
        cleaned = line.strip().strip('"').strip("'")
        if cleaned and cleaned.lower().endswith(trender_nk_parser.SCRIPT_EXTS):
            paths.append(cleaned.replace("\\", "/"))
    return paths


def _windows_drive_unc_map():
    """Return { 'Y': '//server/share', ... } from HKCU\\Network on Windows."""
    mapping = {}
    if sys.platform != "win32":
        return mapping
    try:
        try:
            import winreg
        except ImportError:
            import _winreg as winreg
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, "Network") as root_key:
            idx = 0
            while True:
                try:
                    letter = winreg.EnumKey(root_key, idx)
                    idx += 1
                    with winreg.OpenKey(root_key, letter) as sub:
                        remote, _ = winreg.QueryValueEx(sub, "RemotePath")
                        if remote:
                            mapping[letter.upper()[:1]] = str(remote).replace("\\", "/").rstrip("/")
                except OSError:
                    break
    except Exception:
        pass
    return mapping


def _resolve_existing_script_path(path, drive_map=None):
    """Return path (with '/') if it exists, or its UNC mapped equivalent on Windows."""
    if not path:
        return ""
    norm = str(path).replace("\\", "/")
    if os.path.isfile(norm):
        return norm
    if sys.platform == "win32" and len(norm) >= 3 and norm[1] == ":":
        dmap = drive_map if drive_map is not None else _windows_drive_unc_map()
        unc_root = dmap.get(norm[0].upper())
        if unc_root:
            candidate = unc_root + "/" + norm[2:].lstrip("/")
            if os.path.isfile(candidate):
                return candidate
    return ""


def resolve_nk_path_for_process(cmdline, titles, recent_files):
    """Resolve (script_path, modified) from process cmdline, window titles, and recent_files."""
    dmap = _windows_drive_unc_map()
    cmd_path = extract_nk_path_from_cmdline(cmdline)
    modified = False
    for title in titles or []:
        fname, mod = parse_nk_filename_from_title(title)
        if mod:
            modified = True
        if cmd_path and fname and os.path.basename(cmd_path).lower() == fname.lower():
            return cmd_path, modified
        if fname:
            resolved = _resolve_existing_script_path(fname, dmap)
            if resolved:
                return resolved, modified
            target = fname.lower()
            for rf in recent_files or []:
                if os.path.basename(rf).lower() == target:
                    resolved = _resolve_existing_script_path(rf, dmap)
                    if resolved:
                        return resolved, modified
    if cmd_path:
        return cmd_path, modified
    return "", modified


def _is_nuke_gui_cmdline(exe_name, cmdline):
    name_low = (exe_name or "").lower()
    if "crashfeedback" in name_low or "python" in name_low:
        return False
    cmd_low = (cmdline or "").lower()
    if any(w in cmd_low for w in ("trender_worker.py", "render_worker.py", "workerapplication.py", "frameserver")):
        return False
    try:
        tokens = shlex.split(cmdline or "", posix=(sys.platform != "win32"))
    except Exception:
        tokens = (cmdline or "").split()
    for tok in tokens[1:]:
        if tok in ("-t", "-x", "-tg", "-ti"):
            return False
    return True


def _get_windows_window_titles_by_pid():
    titles_by_pid = {}
    if sys.platform != "win32":
        return titles_by_pid
    try:
        import ctypes
        from ctypes import wintypes

        user32 = ctypes.windll.user32
        EnumWindowsProc = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)

        def _cb(hwnd, _lparam):
            if not user32.IsWindowVisible(hwnd):
                return True
            length = user32.GetWindowTextLengthW(hwnd)
            if length <= 0:
                return True
            buf = ctypes.create_unicode_buffer(length + 1)
            user32.GetWindowTextW(hwnd, buf, length + 1)
            pid = wintypes.DWORD()
            user32.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
            text = buf.value.strip()
            if text:
                titles_by_pid.setdefault(int(pid.value), []).append(text)
            return True

        user32.EnumWindows(EnumWindowsProc(_cb), 0)
    except Exception:
        pass
    return titles_by_pid


def _discover_os_nuke_processes():
    procs = []
    if sys.platform == "win32":
        titles_by_pid = _get_windows_window_titles_by_pid()
        ps_cmd = (
            "Get-CimInstance Win32_Process -Filter \"name like 'Nuke%'\" "
            "| Select-Object ProcessId,Name,CommandLine,ExecutablePath | ConvertTo-Json -Compress"
        )
        try:
            startupinfo = subprocess.STARTUPINFO()
            startupinfo.dwFlags |= getattr(subprocess, "STARTF_USESHOWWINDOW", 1)
            out = subprocess.check_output(
                ["powershell", "-NoProfile", "-Command", ps_cmd],
                stderr=subprocess.STDOUT,
                startupinfo=startupinfo,
                timeout=8,
            )
            text = out.decode("utf-8", errors="replace").strip()
            if not text:
                return []
            data = json.loads(text)
            if isinstance(data, dict):
                data = [data]
            for row in data:
                pid = int(row.get("ProcessId") or 0)
                name = str(row.get("Name") or "")
                cmdline = str(row.get("CommandLine") or "")
                exe_path = str(row.get("ExecutablePath") or "")
                if pid and _is_nuke_gui_cmdline(name, cmdline):
                    procs.append({
                        "pid": pid,
                        "name": name,
                        "cmdline": cmdline,
                        "executable": exe_path,
                        "titles": titles_by_pid.get(pid, []),
                    })
        except Exception:
            pass
    else:
        try:
            out = subprocess.check_output(["ps", "-eo", "pid,args"], stderr=subprocess.STDOUT, timeout=5)
            for line in out.decode("utf-8", errors="replace").splitlines()[1:]:
                parts = line.strip().split(None, 1)
                if len(parts) < 2:
                    continue
                pid = int(parts[0])
                cmdline = parts[1]
                exe_path = cmdline.split()[0]
                exe = os.path.basename(exe_path)
                if exe.lower().startswith("nuke") and _is_nuke_gui_cmdline(exe, cmdline):
                    procs.append({
                        "pid": pid,
                        "name": exe,
                        "cmdline": cmdline,
                        "executable": exe_path if os.path.isfile(exe_path) else "",
                        "titles": [],
                    })
        except Exception:
            pass
    return procs


def discover_os_nuke_sessions():
    recent = read_nuke_recent_files()
    sessions = []
    for proc in _discover_os_nuke_processes():
        script_path, modified = resolve_nk_path_for_process(proc["cmdline"], proc["titles"], recent)
        sessions.append({
            "source": "os",
            "pid": proc["pid"],
            "nuke_version": proc["name"],
            "nuke_exe": proc.get("executable", ""),
            "script_path": script_path,
            "modified": modified,
            "port": None,
        })
    return sessions


def read_os_nuke_session(session):
    """Parse .nk (or newer .autosave) for an OS-detected Nuke session."""
    script_path = session.get("script_path") or ""
    if not script_path or not os.path.isfile(script_path):
        raise IOError("Running Nuke session has no saved .nk script path.")

    parse_target = script_path
    used_autosave = False
    autosave_path = script_path + ".autosave"
    if os.path.isfile(autosave_path):
        try:
            if os.path.getmtime(autosave_path) > os.path.getmtime(script_path):
                parse_target = autosave_path
                used_autosave = True
        except OSError:
            pass

    parsed = trender_nk_parser.parse_nk_file(parse_target, include_disabled=False)
    return {
        "source": "os",
        "pid": session.get("pid"),
        "nuke_version": session.get("nuke_version", ""),
        "nuke_exe": session.get("nuke_exe", ""),
        "nuke_mode": trender_nk_parser.nuke_mode_for_script(script_path),
        "script_path": script_path,
        "snapshot_source": parse_target,
        "modified": bool(session.get("modified")) or used_autosave,
        "used_autosave": used_autosave,
        "first_frame": parsed["first_frame"],
        "last_frame": parsed["last_frame"],
        "fps": parsed["fps"],
        "format": parsed["format"],
        "views": parsed["views"],
        "selected_writes": [],
        "write_nodes": parsed["write_nodes"],
    }


# ----------------------------------------------------------------------
# Unified Detection (Tier 1 Bridge + Tier 2 OS Fallback)
# ----------------------------------------------------------------------
def detect_live_nuke_sessions():
    """Return active Nuke GUI sessions, preferring Tier 1 Live Bridge over Tier 2 OS Scan."""
    sessions = []
    bridge_pids = set()

    bdir = _bridge_dir()
    if os.path.isdir(bdir):
        for fn in os.listdir(bdir):
            if not (fn.startswith("nuke_") and fn.endswith(".json")):
                continue
            fpath = os.path.join(bdir, fn)
            info = _read_json_file(fpath)
            if not info or not info.get("port"):
                continue
            try:
                ping = _http_get_json("http://127.0.0.1:%d/ping" % int(info["port"]), timeout=1.5)
                if ping.get("ok"):
                    pid = int(ping.get("pid") or info.get("pid") or 0)
                    bridge_pids.add(pid)
                    sessions.append({
                        "source": "bridge",
                        "pid": pid,
                        "nuke_version": ping.get("nuke_version") or info.get("nuke_version", ""),
                        "nuke_exe": info.get("executable", ""),
                        "script_path": ping.get("script_path", ""),
                        "modified": bool(ping.get("modified", False)),
                        "port": int(info["port"]),
                    })
                    continue
            except Exception:
                pass
            try:
                os.remove(fpath)
            except OSError:
                pass

    for os_sess in discover_os_nuke_sessions():
        if os_sess["pid"] not in bridge_pids:
            sessions.append(os_sess)

    return sessions


def fetch_session_payload(session):
    """Fetch live script + Write nodes from either Tier 1 bridge or Tier 2 OS session."""
    if session.get("source") == "bridge" and session.get("port"):
        return _http_get_json("http://127.0.0.1:%d/active-script" % int(session["port"]), timeout=3.0)
    return read_os_nuke_session(session)


def request_bridge_snapshot(session, dest_path):
    """Ask Tier 1 Nuke bridge to save a temp snapshot (including unsaved edits)."""
    if session.get("source") == "bridge" and session.get("port"):
        try:
            res = _http_post_json(
                "http://127.0.0.1:%d/save-snapshot" % int(session["port"]),
                {"dest": str(dest_path)},
                timeout=5.0,
            )
            return bool(res.get("ok")) and os.path.isfile(dest_path)
        except Exception:
            return False
    return False


def insert_read_in_live_nuke(file_path, first_frame, last_frame, pid=None):
    """Send an output sequence/movie to an open Tier 1 Nuke bridge as a Read node."""
    sessions = [s for s in detect_live_nuke_sessions() if s.get("source") == "bridge" and s.get("port")]
    if pid is not None:
        matched = [s for s in sessions if s.get("pid") == pid]
        if matched:
            sessions = matched
    if not sessions:
        return False
    for sess in sessions:
        try:
            res = _http_post_json(
                "http://127.0.0.1:%d/insert-read" % int(sess["port"]),
                {"file": file_path, "first": int(first_frame), "last": int(last_frame)},
                timeout=2.0,
            )
            if res.get("ok"):
                return True
        except Exception:
            pass
    return False


# ----------------------------------------------------------------------
# Tier 3: 1-Click Nuke Hook Installer (~/.nuke/init.py)
# ----------------------------------------------------------------------
def _user_nuke_init_path():
    return str(trender_paths.nuke_user_dir() / "init.py")


def is_nuke_hook_installed(init_path=None):
    """Return True if ~/.nuke/init.py already registers this TRender+ folder."""
    path = init_path or _user_nuke_init_path()
    if not os.path.isfile(path):
        return False
    try:
        with open(path, "rb") as fh:
            text = fh.read().decode("utf-8", errors="replace")
    except Exception:
        return False
    repo = str(trender_paths.APP_ROOT).replace("\\", "/")
    return (_MARKER_START in text) or (repo.lower() in text.replace("\\", "/").lower())


def install_nuke_hook(init_path=None):
    """Add nuke.pluginAddPath(...) to ~/.nuke/init.py safely with backup."""
    path = init_path or _user_nuke_init_path()
    nuke_dir = os.path.dirname(path)
    _makedirs_exist_ok(nuke_dir)
    if is_nuke_hook_installed(path):
        return path

    existing = ""
    if os.path.isfile(path):
        with open(path, "rb") as fh:
            existing = fh.read().decode("utf-8", errors="replace")
        bak = path + ".trender_backup"
        if not os.path.isfile(bak):
            shutil.copy2(path, bak)

    repo = str(trender_paths.APP_ROOT).replace("\\", "/")
    snippet = (
        "\n%s\n"
        "import nuke\n"
        'nuke.pluginAddPath("%s")\n'
        "%s\n"
    ) % (_MARKER_START, repo, _MARKER_END)

    new_text = existing.rstrip() + ("\n" if existing.strip() else "") + snippet
    with open(path, "wb") as fh:
        fh.write(new_text.encode("utf-8"))
    return path


def uninstall_nuke_hook(init_path=None):
    """Remove the TRender+ block from ~/.nuke/init.py."""
    path = init_path or _user_nuke_init_path()
    if not os.path.isfile(path):
        return False
    with open(path, "rb") as fh:
        text = fh.read().decode("utf-8", errors="replace")
    pattern = re.compile(r"\n?%s.*?%s\n?" % (re.escape(_MARKER_START), re.escape(_MARKER_END)), re.S)
    updated, count = pattern.subn("\n", text)
    if count == 0:
        return False
    with open(path, "wb") as fh:
        fh.write(updated.strip().encode("utf-8") + (b"\n" if updated.strip() else b""))
    return True
