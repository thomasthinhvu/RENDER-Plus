"""Lightweight cross-platform Farm Slave daemon, LAN discovery beacon, and service installer for TRender+."""
from __future__ import division, print_function

import glob
import json
import os
import platform
import re
import secrets
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
import zipfile

try:
    from http.server import BaseHTTPRequestHandler, HTTPServer
    from socketserver import ThreadingMixIn
    from urllib.request import Request, urlopen
    from urllib.error import URLError, HTTPError
except ImportError:
    from BaseHTTPServer import BaseHTTPRequestHandler, HTTPServer
    from SocketServer import ThreadingMixIn
    from urllib2 import Request, urlopen, URLError, HTTPError

try:
    import psutil
except ImportError:
    psutil = None

DISCOVERY_UDP_PORT = 8791
SLAVE_HTTP_PORT = 8792
SERVICE_NAME = "TRenderPlus_Slave"
MAC_PLIST_NAME = "com.trenderplus.slave.plist"
LINUX_UNIT_NAME = "trenderplus-slave.service"

APP_DIR = os.path.dirname(os.path.abspath(__file__))


def _os_key():
    sys_name = platform.system().lower()
    if sys_name.startswith("win"):
        return "win"
    if sys_name == "darwin":
        return "mac"
    return "linux"


def _local_ip():
    try:
        s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        s.settimeout(0.3)
        s.connect(("8.8.8.8", 80))
        ip = s.getsockname()[0]
        s.close()
        return ip
    except Exception:
        try:
            return socket.gethostbyname(socket.gethostname())
        except Exception:
            return "127.0.0.1"


def detect_local_nuke(preferred_version=""):
    """Find installed Nuke executable path and version string on Windows/macOS/Linux."""
    fake = os.environ.get("TRENDER_FAKE_NUKE", "").strip()
    if fake and os.path.isfile(fake):
        m = re.search(r"Nuke(\d+\.\d+(?:v\d+)?)", fake, re.I)
        return fake, (m.group(1) if m else "fake")
    candidates = []
    os_k = _os_key()
    if os_k == "win":
        for pat in (
            r"C:\Program Files\Nuke*\Nuke*.exe",
            r"D:\Program Files\Nuke*\Nuke*.exe",
        ):
            for p in glob.glob(pat):
                bn = os.path.basename(p)
                if re.match(r"^Nuke\d+\.\d+\.exe$", bn, re.I):
                    candidates.append(p)
    elif os_k == "mac":
        for pat in ("/Applications/Nuke*/Nuke*.app/Contents/MacOS/Nuke*",):
            for p in glob.glob(pat):
                if os.path.isfile(p) and os.access(p, os.X_OK):
                    candidates.append(p)
    else:
        for pat in ("/usr/local/Nuke*/Nuke*", "/opt/Foundry/Nuke*/Nuke*"):
            for p in glob.glob(pat):
                if os.path.isfile(p) and os.access(p, os.X_OK) and re.match(r"^Nuke\d+\.\d+", os.path.basename(p)):
                    candidates.append(p)
    if not candidates:
        which_nuke = shutil.which("Nuke") or shutil.which("nuke")
        if which_nuke:
            candidates.append(which_nuke)
    if not candidates:
        return "", ""
    candidates.sort(reverse=True)
    if preferred_version:
        ver_maj = preferred_version.split("v")[0].strip()
        for c in candidates:
            if preferred_version in c or (ver_maj and ver_maj in c):
                m = re.search(r"(\d+\.\d+(?:v\d+)?)", c)
                return c, (m.group(1) if m else preferred_version)
    chosen = candidates[0]
    m = re.search(r"(\d+\.\d+(?:v\d+)?)", chosen)
    return chosen, (m.group(1) if m else "")


def collect_node_profile(nuke_exe="", nuke_version="", state="idle", current_job="", port=SLAVE_HTTP_PORT, source="slave_service"):
    """Collect lightweight hardware & Nuke metadata for Farm UI discovery."""
    if not nuke_exe:
        nuke_exe, det_ver = detect_local_nuke(nuke_version)
        if det_ver and not nuke_version:
            nuke_version = det_ver
    host = socket.gethostname() or "node"
    os_k = _os_key()
    cpu_pct = 0.0
    ram_pct = 0.0
    ram_gb = 0
    if psutil:
        try:
            cpu_pct = float(psutil.cpu_percent(interval=None))
            vm = psutil.virtual_memory()
            ram_pct = float(vm.percent)
            ram_gb = int(round(vm.total / float(1024 ** 3)))
        except Exception:
            pass
    return {
        "node_id": "%s-%s" % (host.lower(), os_k),
        "name": host,
        "os": os_k,
        "ip": _local_ip(),
        "port": int(port),
        "cpu_count": int(os.cpu_count() or 1),
        "cpu": round(cpu_pct, 1),
        "ram": round(ram_pct, 1),
        "ram_gb": ram_gb,
        "nuke_exe": nuke_exe,
        "nuke_version": nuke_version or "-",
        "state": state,
        "current_job": current_job,
        "source": source,
    }


def _http_post_json(url, payload, token="", timeout=10.0):
    raw = json.dumps(payload).encode("utf-8")
    headers = {"Content-Type": "application/json"}
    if token:
        headers["X-TRender-Token"] = token
        headers["Authorization"] = "Bearer %s" % token
    req = Request(url, data=raw, headers=headers)
    resp = urlopen(req, timeout=timeout)
    data = resp.read().decode("utf-8", errors="replace")
    return json.loads(data) if data.strip() else {"ok": True}


def _http_download(url, dest_path, token="", timeout=30.0):
    headers = {}
    if token:
        headers["X-TRender-Token"] = token
        headers["Authorization"] = "Bearer %s" % token
    req = Request(url, headers=headers)
    resp = urlopen(req, timeout=timeout)
    with open(dest_path, "wb") as f:
        while True:
            chunk = resp.read(65536)
            if not chunk:
                break
            f.write(chunk)
    return dest_path


def _http_upload_frame(master_url, job_id, write_name, frame_num, file_path, chunk_id="", token="", timeout=60.0):
    url = "%s/farm/job/%s/upload-frame" % (master_url.rstrip("/"), job_id)
    with open(file_path, "rb") as f:
        raw = f.read()
    headers = {
        "Content-Type": "application/octet-stream",
        "X-Write-Name": str(write_name),
        "X-Frame": str(frame_num),
        "X-Filename": os.path.basename(file_path),
        "X-Chunk-Id": str(chunk_id),
        "Content-Length": str(len(raw)),
    }
    if token:
        headers["X-TRender-Token"] = token
        headers["Authorization"] = "Bearer %s" % token
    req = Request(url, data=raw, headers=headers)
    resp = urlopen(req, timeout=timeout)
    data = resp.read().decode("utf-8", errors="replace")
    return json.loads(data) if data.strip() else {"ok": True}


def _find_rendered_file(out_dir, frame_num):
    """Find the frame file rendered by Nuke into Slave temp output directory."""
    if not os.path.isdir(out_dir):
        return ""
    f4 = "%04d" % int(frame_num)
    f5 = "%05d" % int(frame_num)
    fs = str(int(frame_num))
    best = ""
    candidates = []
    for name in sorted(os.listdir(out_dir)):
        if name.endswith(".tmp") or name.startswith("."):
            continue
        full = os.path.join(out_dir, name)
        if not os.path.isfile(full):
            continue
        stem = os.path.splitext(name)[0]
        if stem.endswith("." + f4) or stem.endswith("_" + f4) or stem.endswith("." + f5) or stem.endswith("_" + f5) or stem.endswith("." + fs) or stem.endswith("_" + fs) or stem == f4 or stem == fs:
            return full
        candidates.append((os.path.getmtime(full), full))
    if len(candidates) == 1:
        best = candidates[0][1]
    elif candidates:
        candidates.sort(reverse=True)
        best = candidates[0][1]
    return best


def _expand_write_pattern_basename(output_pattern, write_name):
    bn = os.path.basename((output_pattern or "").replace("\\", "/"))
    if not bn:
        return "%s.%%04d.exr" % write_name
    return bn


class _ThreadingHTTPServer(ThreadingMixIn, HTTPServer):
    daemon_threads = True
    allow_reuse_address = True


class DiscoveryBeacon(object):
    """UDP LAN broadcast responder on port 8791 so Master discovers this Slave automatically."""

    def __init__(self, profile_fn, udp_port=DISCOVERY_UDP_PORT):
        self._profile_fn = profile_fn
        self.udp_port = int(udp_port)
        self._sock = None
        self._stop = threading.Event()
        self._thread = None

    def start(self):
        sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        sock.bind(("", self.udp_port))
        sock.settimeout(0.5)
        self._sock = sock
        self._stop.clear()
        self._thread = threading.Thread(target=self._loop, daemon=True)
        self._thread.start()

    def _loop(self):
        while not self._stop.is_set():
            try:
                data, addr = self._sock.recvfrom(4096)
            except socket.timeout:
                continue
            except OSError:
                break
            try:
                msg = json.loads(data.decode("utf-8", errors="replace"))
            except Exception:
                continue
            if msg.get("type") == "TRENDER_DISCOVER":
                reply = json.dumps({
                    "type": "TRENDER_SLAVE_HELLO",
                    "profile": self._profile_fn(),
                }).encode("utf-8")
                try:
                    self._sock.sendto(reply, addr)
                except OSError:
                    pass

    def stop(self):
        self._stop.set()
        if self._sock:
            try:
                self._sock.close()
            except Exception:
                pass
            self._sock = None


class SlaveHttpServer(object):
    """HTTP execution endpoint for a TRender+ Farm Slave (standalone service or built-in GUI mode)."""

    def __init__(self, host="0.0.0.0", port=SLAVE_HTTP_PORT, token="", source="slave_service",
                 enable_beacon=True, config=None):
        self.host = host
        self.port = int(port)
        self.token = token or ""
        self.source = source
        self.enable_beacon = bool(enable_beacon)
        self.config = dict(config or {})
        self._lock = threading.Lock()
        self._state = "idle"
        self._current_job = ""
        self._active_proc = None
        self._cancel_event = threading.Event()
        self._server = None
        self._thread = None
        self._beacon = None

    def get_profile(self):
        return collect_node_profile(
            nuke_exe=self.config.get("nuke_exe", ""),
            state=self._state,
            current_job=self._current_job,
            port=self.port,
            source=self.source,
        )

    def _run_chunk_job(self, req):
        chunk_id = str(req.get("chunk_id") or "")
        job_id = str(req.get("job_id") or "")
        master_url = str(req.get("master_url") or "").rstrip("/")
        master_token = str(req.get("token") or "")
        writes = list(req.get("writes") or ["Write1"])
        write_outputs = dict(req.get("write_outputs") or {})
        frames = [int(x) for x in (req.get("frames") or [])]
        opts = dict(req.get("opts") or {})
        nuke_ver = str(req.get("nuke_version") or "")
        nuke_exe = str(req.get("nuke_exe") or "") or self.config.get("nuke_exe") or detect_local_nuke(nuke_ver)[0]
        workdir = tempfile.mkdtemp(prefix="trender_slave_%s_" % (job_id[:12] or "job"))
        try:
            self._cancel_event.clear()
            if not nuke_exe or not os.path.isfile(nuke_exe):
                raise RuntimeError("Nuke executable not found on slave node (%s)" % (nuke_ver or "any"))
            snap_url = "%s/farm/job/%s/snapshot.nk" % (master_url, job_id)
            local_nk = os.path.join(workdir, "snapshot.nk")
            _http_download(snap_url, local_nk, token=master_token, timeout=30.0)

            out_root = os.path.join(workdir, "out")
            os.makedirs(out_root)
            farm_write_override = {}
            write_out_dirs = {}
            for w in writes:
                wdir = os.path.join(out_root, w)
                if not os.path.isdir(wdir):
                    os.makedirs(wdir)
                bn = _expand_write_pattern_basename(write_outputs.get(w, ""), w)
                pat = (wdir + "/" + bn).replace("\\", "/")
                farm_write_override[w] = pat
                write_out_dirs[w] = wdir

            worker_opts = dict(opts)
            if self.config.get("path_mappings") and not worker_opts.get("path_mappings"):
                worker_opts["path_mappings"] = self.config.get("path_mappings")
            worker_opts["farm_write_override"] = farm_write_override
            if self.config.get("local_cache_root"):
                worker_opts["local_cache_root"] = self.config.get("local_cache_root")

            worker_script = os.path.join(APP_DIR, "trender_worker.py")
            cmd = [nuke_exe]
            if opts.get("use_nukex", True):
                cmd.append("--nukex")
            if opts.get("use_gpu", True):
                cmd.extend(["--gpu", "0"])
            if opts.get("proxy_mode", False):
                cmd.append("-p")
            threads = int(opts.get("threads") or max(1, (os.cpu_count() or 4) // 2))
            ram_gb = int(opts.get("ram_gb") or 16)
            cmd.extend(["-i", "-m", str(threads), "-c", "%dG" % ram_gb, "-t", worker_script])

            env = os.environ.copy()
            env["TRENDER_ARGS"] = json.dumps([
                local_nk,
                str(req.get("original_script") or local_nk),
                "|".join(writes),
            ])
            env["TRENDER_OPTS"] = json.dumps(worker_opts)

            proc = subprocess.Popen(
                cmd,
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                env=env,
                cwd=APP_DIR,
            )
            with self._lock:
                self._active_proc = proc

            ready = False
            while True:
                if self._cancel_event.is_set():
                    try:
                        proc.terminate()
                    except Exception:
                        pass
                    raise RuntimeError("Cancelled by master")
                line_b = proc.stdout.readline()
                if not line_b:
                    break
                line = line_b.decode("utf-8", errors="replace").strip()
                if "TRD READY" in line or "JKR READY" in line:
                    ready = True
                    frames_spec = ",".join(str(f) for f in frames)
                    proc.stdin.write(("RENDER %s %s\nQUIT\n" % (chunk_id or "C01", frames_spec)).encode("utf-8"))
                    proc.stdin.flush()
                elif "TRD FRAME " in line or "JKR FRAME " in line:
                    m_fr = re.search(r"(?:TRD|JKR) FRAME\s+(-?\d+)", line)
                    if not m_fr:
                        continue
                    f_done = int(m_fr.group(1))
                    for w_done in writes:
                        wdir = write_out_dirs.get(w_done) or write_out_dirs.get(writes[0])
                        rendered = _find_rendered_file(wdir, f_done)
                        if rendered and os.path.isfile(rendered):
                            _http_upload_frame(
                                master_url, job_id, w_done, f_done, rendered,
                                chunk_id=chunk_id, token=master_token,
                            )
                            try:
                                os.remove(rendered)
                            except OSError:
                                pass
                elif "TRD ERROR " in line or "TRD FAIL " in line or "JKR ERROR " in line or "JKR FAIL " in line:
                    err_msg = line
                    try:
                        proc.kill()
                    except Exception:
                        pass
                    raise RuntimeError(err_msg)

            rc = proc.wait()
            if not ready or rc != 0:
                raise RuntimeError("Nuke worker exited with code %s (ready=%s)" % (rc, ready))

            # Catch any remaining rendered files just in case DONE order raced
            for w in writes:
                wdir = write_out_dirs.get(w, "")
                if os.path.isdir(wdir):
                    for fn in sorted(os.listdir(wdir)):
                        full = os.path.join(wdir, fn)
                        if os.path.isfile(full) and not fn.endswith(".tmp"):
                            m = re.search(r"(\d+)\.[^.]+$", fn)
                            fnum = int(m.group(1)) if m else (frames[0] if frames else 1)
                            _http_upload_frame(
                                master_url, job_id, w, fnum, full,
                                chunk_id=chunk_id, token=master_token,
                            )
            if master_url:
                _http_post_json("%s/chunk/complete" % master_url, {
                    "chunk_id": chunk_id,
                    "job_id": job_id,
                    "node_id": self.get_profile()["node_id"],
                    "frames": frames,
                }, token=master_token)
        except Exception as exc:
            if master_url:
                try:
                    _http_post_json("%s/chunk/fail" % master_url, {
                        "chunk_id": chunk_id,
                        "job_id": job_id,
                        "node_id": self.get_profile()["node_id"],
                        "error": str(exc)[:400],
                    }, token=master_token)
                except Exception:
                    pass
        finally:
            with self._lock:
                self._active_proc = None
                self._state = "idle"
                self._current_job = ""
            shutil.rmtree(workdir, ignore_errors=True)

    def start(self):
        slave = self

        class _Handler(BaseHTTPRequestHandler):
            def log_message(self, format, *args):
                return

            def _auth_ok(self):
                if not slave.token:
                    return True
                hdr = self.headers.get("Authorization", "")
                tok = hdr[7:].strip() if hdr.startswith("Bearer ") else self.headers.get("X-TRender-Token", "").strip()
                return secrets.compare_digest(tok, slave.token)

            def _send(self, code, obj):
                raw = json.dumps(obj).encode("utf-8")
                self.send_response(code)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(raw)))
                self.end_headers()
                self.wfile.write(raw)

            def _body(self):
                try:
                    n = int(self.headers.get("Content-Length", "0") or "0")
                except ValueError:
                    n = 0
                if n <= 0 or n > 2097152:
                    return {}
                raw = self.rfile.read(n).decode("utf-8", errors="replace")
                return json.loads(raw) if raw.strip() else {}

            def do_GET(self):
                if self.path == "/ping":
                    prof = slave.get_profile()
                    prof["auth_required"] = bool(slave.token)
                    return self._send(200, {"ok": True, "profile": prof})
                return self._send(404, {"ok": False})

            def do_POST(self):
                if not self._auth_ok():
                    return self._send(401, {"ok": False, "error": "unauthorized"})
                b = self._body()
                if self.path == "/render-chunk":
                    with slave._lock:
                        if slave._state == "busy":
                            return self._send(409, {"ok": False, "error": "slave busy", "current_job": slave._current_job})
                        slave._state = "busy"
                        slave._current_job = str(b.get("job_id") or b.get("chunk_id") or "rendering")
                    t = threading.Thread(target=slave._run_chunk_job, args=(b,), daemon=True)
                    t.start()
                    return self._send(202, {"ok": True, "accepted": True, "chunk_id": b.get("chunk_id", "")})
                if self.path == "/cancel":
                    slave._cancel_event.set()
                    with slave._lock:
                        proc = slave._active_proc
                    if proc is not None:
                        try:
                            proc.terminate()
                        except Exception:
                            pass
                    return self._send(200, {"ok": True})
                return self._send(404, {"ok": False})

        self._server = _ThreadingHTTPServer((self.host, self.port), _Handler)
        self.port = self._server.server_address[1]
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()
        if self.enable_beacon:
            try:
                self._beacon = DiscoveryBeacon(self.get_profile)
                self._beacon.start()
            except Exception:
                self._beacon = None
        return self.port

    def stop(self):
        self._cancel_event.set()
        if self._beacon:
            self._beacon.stop()
            self._beacon = None
        if self._server:
            try:
                self._server.shutdown()
                self._server.server_close()
            except Exception:
                pass
            self._server = None


# ---------------------------------------------------------------------------
# Auto-start Service Install / Uninstall (Windows / macOS / Linux)
# ---------------------------------------------------------------------------

def _win_startup_vbs_path():
    appdata = os.environ.get("APPDATA", os.path.expanduser("~"))
    return os.path.join(appdata, "Microsoft", "Windows", "Start Menu", "Programs", "Startup", SERVICE_NAME + ".vbs")


def _mac_plist_path():
    return os.path.expanduser("~/Library/LaunchAgents/" + MAC_PLIST_NAME)


def _linux_unit_path():
    return os.path.expanduser("~/.config/systemd/user/" + LINUX_UNIT_NAME)


def is_slave_service_installed():
    os_k = _os_key()
    if os_k == "win":
        if os.path.isfile(_win_startup_vbs_path()):
            return True
        try:
            r = subprocess.run(
                ["schtasks", "/Query", "/TN", SERVICE_NAME],
                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
            )
            return r.returncode == 0
        except Exception:
            return False
    if os_k == "mac":
        return os.path.isfile(_mac_plist_path())
    return os.path.isfile(_linux_unit_path())


def install_slave_service(port=SLAVE_HTTP_PORT, python_exe="", app_dir=""):
    """Install lightweight Slave background service that auto-starts on login."""
    os_k = _os_key()
    ad = os.path.abspath(app_dir or APP_DIR)
    slave_py = os.path.join(ad, "trender_slave.py")
    py = python_exe or sys.executable
    if os_k == "win":
        pyw = os.path.join(os.path.dirname(py), "pythonw.exe")
        if os.path.isfile(pyw):
            py = pyw
        cmd_line = '"%s" "%s" --daemon --port %d' % (py, slave_py, int(port))
        try:
            r = subprocess.run(
                ["schtasks", "/Create", "/F", "/SC", "ONLOGON", "/TN", SERVICE_NAME, "/TR", cmd_line],
                capture_output=True, text=True,
                creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
            )
            if r.returncode == 0:
                return True, "Installed Windows Scheduled Task '%s' (runs silently at login on port %d)." % (SERVICE_NAME, int(port))
        except Exception:
            pass
        # Fallback to Startup folder VBS (silent, requires zero admin)
        vbs = _win_startup_vbs_path()
        vbs_dir = os.path.dirname(vbs)
        if not os.path.isdir(vbs_dir):
            os.makedirs(vbs_dir)
        vbs_body = (
            'Set WshShell = CreateObject("WScript.Shell")\n'
            'WshShell.Run "%s", 0, False\n' % cmd_line.replace('"', '""')
        )
        with open(vbs, "w") as f:
            f.write(vbs_body)
        return True, "Installed Windows Startup launcher:\n%s\n(runs silently at login on port %d)." % (vbs, int(port))
    if os_k == "mac":
        plist = _mac_plist_path()
        pdir = os.path.dirname(plist)
        if not os.path.isdir(pdir):
            os.makedirs(pdir)
        content = """<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>Label</key><string>com.trenderplus.slave</string>
  <key>ProgramArguments</key><array>
    <string>%s</string><string>%s</string><string>--daemon</string><string>--port</string><string>%d</string>
  </array>
  <key>WorkingDirectory</key><string>%s</string>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
</dict></plist>
""" % (py, slave_py, int(port), ad)
        with open(plist, "w") as f:
            f.write(content)
        try:
            subprocess.run(["launchctl", "unload", plist], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            subprocess.run(["launchctl", "load", "-w", plist], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        except Exception:
            pass
        return True, "Installed macOS LaunchAgent:\n%s" % plist
    unit = _linux_unit_path()
    udir = os.path.dirname(unit)
    if not os.path.isdir(udir):
        os.makedirs(udir)
    unit_txt = """[Unit]
Description=TRender+ Farm Slave Daemon
After=network-online.target

[Service]
Type=simple
WorkingDirectory=%s
ExecStart=%s %s --daemon --port %d
Restart=always
RestartSec=5

[Install]
WantedBy=default.target
""" % (ad, py, slave_py, int(port))
    with open(unit, "w") as f:
        f.write(unit_txt)
    try:
        subprocess.run(["systemctl", "--user", "daemon-reload"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        subprocess.run(["systemctl", "--user", "enable", "--now", LINUX_UNIT_NAME], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    except Exception:
        pass
    return True, "Installed Linux systemd user service:\n%s" % unit


def uninstall_slave_service():
    os_k = _os_key()
    removed = []
    if os_k == "win":
        try:
            r = subprocess.run(
                ["schtasks", "/Delete", "/F", "/TN", SERVICE_NAME],
                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
            )
            if r.returncode == 0:
                removed.append("Scheduled Task %s" % SERVICE_NAME)
        except Exception:
            pass
        vbs = _win_startup_vbs_path()
        if os.path.isfile(vbs):
            os.remove(vbs)
            removed.append(vbs)
    elif os_k == "mac":
        plist = _mac_plist_path()
        if os.path.isfile(plist):
            try:
                subprocess.run(["launchctl", "unload", plist], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            except Exception:
                pass
            os.remove(plist)
            removed.append(plist)
    else:
        unit = _linux_unit_path()
        if os.path.isfile(unit):
            try:
                subprocess.run(["systemctl", "--user", "disable", "--now", LINUX_UNIT_NAME], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            except Exception:
                pass
            os.remove(unit)
            removed.append(unit)
    if removed:
        return True, "Uninstalled Slave Service:\n" + "\n".join(removed)
    return True, "No Slave Service installation found."


# ---------------------------------------------------------------------------
# Portable Minimal Slave Zip Builder (for render farm worker machines)
# ---------------------------------------------------------------------------

PORTABLE_SLAVE_FILES = (
    "trender_slave.py",
    "trender_worker.py",
    "trender_farm.py",
    "trender_local_cache.py",
    "trender_paths.py",
    "trender_nk_parser.py",
)


def export_portable_slave_installer(zip_path, port=SLAVE_HTTP_PORT, token="", path_mappings=""):
    """Build a compact portable Slave package (.zip) with Windows/macOS/Linux auto-start scripts."""
    zdir = os.path.dirname(os.path.abspath(zip_path))
    if zdir and not os.path.isdir(zdir):
        os.makedirs(zdir)
    prefix = "TRenderPlus_Slave"
    cfg = {
        "port": int(port),
        "token": str(token or ""),
        "path_mappings": str(path_mappings or ""),
    }
    win_bat = (
        "@echo off\r\n"
        "cd /d \"%~dp0\"\r\n"
        "where python >nul 2>nul || (\r\n"
        "  echo Python 3 is required to run TRenderPlus Slave.\r\n"
        "  pause\r\n"
        "  exit /b 1\r\n"
        ")\r\n"
        "python trender_slave.py --install-service --port " + str(int(port)) + "\r\n"
        "start \"TRender+ Slave\" /min pythonw trender_slave.py --daemon --port " + str(int(port)) + "\r\n"
        "echo TRender+ Slave Service installed and started on port " + str(int(port)) + "!\r\n"
        "pause\r\n"
    )
    sh_script = (
        "#!/usr/bin/env bash\n"
        "cd \"$(dirname \"$0\")\"\n"
        "PY=$(command -v python3 || command -v python)\n"
        "\"$PY\" trender_slave.py --install-service --port " + str(int(port)) + "\n"
        "nohup \"$PY\" trender_slave.py --daemon --port " + str(int(port)) + " >/tmp/trender_slave.log 2>&1 &\n"
        "echo \"TRender+ Slave Service installed and started on port " + str(int(port)) + "\"\n"
    )
    readme = (
        "TRender+ Lightweight Farm Slave\n"
        "===============================\n\n"
        "1. Windows: Double-click install_slave_windows.bat\n"
        "2. macOS / Linux: Run chmod +x install_slave_mac_linux.sh && ./install_slave_mac_linux.sh\n\n"
        "Once running, the node listens on TCP port %d and UDP discovery port %d.\n"
        "On the Master workstation, open TRender+ -> Farm tab -> Scan LAN.\n" % (int(port), DISCOVERY_UDP_PORT)
    )
    with zipfile.ZipFile(zip_path, "w", zipfile.ZIP_DEFLATED) as zf:
        for fn in PORTABLE_SLAVE_FILES:
            src = os.path.join(APP_DIR, fn)
            if os.path.isfile(src):
                zf.write(src, "%s/%s" % (prefix, fn))
        zf.writestr("%s/slave_config.json" % prefix, json.dumps(cfg, indent=2))
        zf.writestr("%s/install_slave_windows.bat" % prefix, win_bat)
        info = zipfile.ZipInfo("%s/install_slave_mac_linux.sh" % prefix)
        info.external_attr = 0o755 << 16
        zf.writestr(info, sh_script)
        zf.writestr("%s/README_SLAVE.txt" % prefix, readme)
    return True, os.path.abspath(zip_path)


def _load_local_config():
    cfg_path = os.path.join(APP_DIR, "slave_config.json")
    if os.path.isfile(cfg_path):
        try:
            with open(cfg_path, "r") as f:
                return json.load(f)
        except Exception:
            pass
    return {}


def main():
    import argparse
    p = argparse.ArgumentParser(description="TRender+ Lightweight Farm Slave")
    p.add_argument("--daemon", action="store_true", help="Run slave HTTP + UDP beacon daemon")
    p.add_argument("--port", type=int, default=SLAVE_HTTP_PORT, help="Slave HTTP port")
    p.add_argument("--token", default="", help="Optional shared auth token")
    p.add_argument("--install-service", action="store_true", help="Install background startup service")
    p.add_argument("--uninstall-service", action="store_true", help="Remove background startup service")
    args = p.parse_args()

    cfg = _load_local_config()
    port = args.port or int(cfg.get("port") or SLAVE_HTTP_PORT)
    token = args.token or str(cfg.get("token") or "")

    if args.install_service:
        ok, msg = install_slave_service(port=port)
        print(msg)
        return 0 if ok else 1
    if args.uninstall_service:
        ok, msg = uninstall_slave_service()
        print(msg)
        return 0 if ok else 1

    srv = SlaveHttpServer(port=port, token=token, source="slave_service", enable_beacon=True, config=cfg)
    actual = srv.start()
    print("TRender+ Farm Slave listening on http://0.0.0.0:%d (UDP beacon %d)" % (actual, DISCOVERY_UDP_PORT))
    sys.stdout.flush()
    try:
        while True:
            time.sleep(1.0)
    except KeyboardInterrupt:
        srv.stop()
    return 0


if __name__ == "__main__":
    sys.exit(main())
