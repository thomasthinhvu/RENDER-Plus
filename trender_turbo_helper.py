# -*- coding: utf-8 -*-
"""Elevated Split-Privilege Hardware Turbo Helper for TRender+.

Runs as Administrator (Windows) or root (macOS/Linux) while TRender+ GUI and
Nuke render workers stay in the normal user session (preserving mapped drives
W:/, Y:/, Explorer Drag-and-Drop, and Live Nuke detection).

Listens ONLY on 127.0.0.1:<ephemeral_port> with a random per-session bearer token
saved to settings/turbo_helper.json, exposing strictly whitelisted GPU power/clock
endpoints.
"""

import argparse
import ctypes
import json
import os
import secrets
import shutil
import subprocess
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, HTTPServer
from socketserver import ThreadingMixIn

import trender_paths


class _ThreadingHTTPServer(ThreadingMixIn, HTTPServer):
    daemon_threads = True
    allow_reuse_address = True


def is_admin():
    if sys.platform != "win32":
        return os.geteuid() == 0 if hasattr(os, "geteuid") else False
    try:
        return bool(ctypes.windll.shell32.IsUserAnAdmin())
    except Exception:
        return False


def _hidden_kwargs():
    if sys.platform == "win32":
        si = subprocess.STARTUPINFO()
        si.dwFlags |= getattr(subprocess, "STARTF_USESHOWWINDOW", 1)
        return {
            "startupinfo": si,
            "creationflags": getattr(subprocess, "CREATE_NO_WINDOW", 0x08000000),
        }
    return {}


def _query_gpu_limits():
    nvsmi = shutil.which("nvidia-smi")
    if not nvsmi:
        return None, None
    try:
        out = subprocess.check_output(
            [
                nvsmi,
                "--query-gpu=power.min_limit,power.max_limit,power.default_limit",
                "--format=csv,noheader,nounits",
            ],
            stderr=subprocess.DEVNULL,
            timeout=5,
            **_hidden_kwargs(),
        )
        line = out.decode("utf-8", errors="replace").strip().splitlines()[0]
        parts = [float(p.strip()) for p in line.split(",")]
        return nvsmi, {"min_w": int(parts[0]), "max_w": int(parts[1]), "default_w": int(parts[2])}
    except Exception:
        return nvsmi, None


def apply_gpu_turbo(power_w=600, lock_clock=False):
    nvsmi, limits = _query_gpu_limits()
    if not nvsmi:
        return False, "nvidia-smi not found"
    target = int(power_w or 0)
    if limits and target > 0:
        target = max(limits["min_w"], min(limits["max_w"], target))
    cmds_ok = True
    msgs = []
    if target > 0:
        r = subprocess.run([nvsmi, "-pl", str(target)], stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=10, **_hidden_kwargs())
        if r.returncode == 0:
            msgs.append("PL=%dW" % target)
        else:
            cmds_ok = False
            msgs.append(r.stderr.decode("utf-8", errors="replace").strip() or "PL failed")
    if lock_clock:
        r2 = subprocess.run([nvsmi, "-lgc", "210,3150"], stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=10, **_hidden_kwargs())
        if r2.returncode == 0:
            msgs.append("LGC=210,3150")
    return cmds_ok, ", ".join(msgs)


def restore_gpu_defaults(power_w=0):
    nvsmi, limits = _query_gpu_limits()
    if not nvsmi:
        return False, "nvidia-smi not found"
    target = int(power_w or (limits["default_w"] if limits else 0) or 0)
    if limits and target > 0:
        target = max(limits["min_w"], min(limits["max_w"], target))
    cmds_ok = True
    msgs = []
    if target > 0:
        r = subprocess.run([nvsmi, "-pl", str(target)], stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=10, **_hidden_kwargs())
        if r.returncode == 0:
            msgs.append("PL=%dW" % target)
        else:
            cmds_ok = False
    subprocess.run([nvsmi, "-rgc"], stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=10, **_hidden_kwargs())
    msgs.append("RGC")
    return cmds_ok, ", ".join(msgs)


def _pid_alive(pid):
    if not pid or pid <= 0:
        return False
    if sys.platform == "win32":
        try:
            SYNCHRONIZE = 0x00100000
            h = ctypes.windll.kernel32.OpenProcess(SYNCHRONIZE, False, int(pid))
            if not h:
                return False
            wait = ctypes.windll.kernel32.WaitForSingleObject(h, 0)
            ctypes.windll.kernel32.CloseHandle(h)
            return wait == 258  # WAIT_TIMEOUT -> still running
        except Exception:
            return False
    try:
        os.kill(int(pid), 0)
        return True
    except OSError:
        return False


def create_server(token, persistent=False, on_gpu_turbo=None, on_gpu_restore=None, shutdown_event=None):
    gpu_turbo_fn = on_gpu_turbo or apply_gpu_turbo
    gpu_restore_fn = on_gpu_restore or restore_gpu_defaults
    stop_ev = shutdown_event or threading.Event()

    class _Handler(BaseHTTPRequestHandler):
        def log_message(self, format, *args):
            return

        def _authorized(self):
            hdr = self.headers.get("Authorization", "")
            tok = hdr[7:].strip() if hdr.startswith("Bearer ") else self.headers.get("X-TRender-Token", "").strip()
            return bool(token) and secrets.compare_digest(tok, token)

        def _send_json(self, code, payload):
            raw = json.dumps(payload).encode("utf-8")
            self.send_response(code)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(raw)))
            self.end_headers()
            self.wfile.write(raw)

        def _read_json(self):
            try:
                length = int(self.headers.get("Content-Length", "0") or "0")
            except ValueError:
                length = 0
            if length <= 0 or length > 65536:
                return {}
            raw = self.rfile.read(length).decode("utf-8", errors="replace")
            return json.loads(raw) if raw.strip() else {}

        def do_GET(self):
            if not self._authorized():
                return self._send_json(401, {"ok": False, "error": "unauthorized"})
            if self.path == "/ping":
                return self._send_json(200, {
                    "ok": True,
                    "admin": is_admin(),
                    "pid": os.getpid(),
                    "persistent": bool(persistent),
                })
            return self._send_json(404, {"ok": False, "error": "not found"})

        def do_POST(self):
            if not self._authorized():
                return self._send_json(401, {"ok": False, "error": "unauthorized"})
            body = self._read_json()
            if self.path == "/gpu-turbo":
                ok, msg = gpu_turbo_fn(body.get("power_w", 600), bool(body.get("lock_clock", False)))
                return self._send_json(200 if ok else 500, {"ok": ok, "detail": msg})
            if self.path == "/gpu-restore":
                ok, msg = gpu_restore_fn(body.get("power_w", 0))
                return self._send_json(200 if ok else 500, {"ok": ok, "detail": msg})
            if self.path == "/shutdown":
                self._send_json(200, {"ok": True})
                if not persistent:
                    stop_ev.set()
                    threading.Thread(target=self.server.shutdown, daemon=True).start()
                return
            return self._send_json(404, {"ok": False, "error": "not found"})

    srv = _ThreadingHTTPServer(("127.0.0.1", 0), _Handler)
    return srv, stop_ev


def default_state_file():
    return str(trender_paths.settings_dir() / "turbo_helper.json")


def main(argv=None):
    parser = argparse.ArgumentParser(description="TRender+ Elevated Turbo Helper")
    parser.add_argument("--state-file", default=default_state_file())
    parser.add_argument("--parent-pid", type=int, default=0)
    parser.add_argument("--persistent", action="store_true")
    args = parser.parse_args(argv)

    token = secrets.token_hex(24)
    srv, stop_ev = create_server(token, persistent=args.persistent)
    port = srv.server_address[1]

    state_dir = os.path.dirname(os.path.abspath(args.state_file))
    os.makedirs(state_dir, exist_ok=True)
    tmp = args.state_file + ".tmp"
    with open(tmp, "wb") as fh:
        fh.write(json.dumps({
            "port": port,
            "token": token,
            "pid": os.getpid(),
            "admin": is_admin(),
            "persistent": bool(args.persistent),
        }, indent=2).encode("utf-8"))
    os.replace(tmp, args.state_file)

    if args.parent_pid > 0 and not args.persistent:
        def _watch_parent():
            while not stop_ev.is_set():
                if not _pid_alive(args.parent_pid):
                    stop_ev.set()
                    srv.shutdown()
                    break
                time.sleep(2.0)

        threading.Thread(target=_watch_parent, daemon=True).start()

    try:
        srv.serve_forever(poll_interval=0.5)
    finally:
        try:
            srv.server_close()
        except Exception:
            pass
        try:
            if os.path.isfile(args.state_file):
                os.remove(args.state_file)
        except OSError:
            pass


if __name__ == "__main__":
    main()
