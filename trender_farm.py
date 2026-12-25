# -*- coding: utf-8 -*-
"""3-OS Path Mapping & Lightweight LAN Render Farm Master for TRender+.

Python 2.7 & 3.x compatible for cross-OS path translation helpers used by
trender_worker.py; FarmMasterServer runs on the Master GUI (Python 3).
"""

from __future__ import print_function

import json
import os
import re
import secrets
import socket
import sys
import threading
import time

try:
    from urllib.request import Request, urlopen
except ImportError:
    from urllib2 import Request, urlopen

try:
    from http.server import BaseHTTPRequestHandler, HTTPServer
    from socketserver import ThreadingMixIn
except ImportError:
    BaseHTTPRequestHandler = object
    HTTPServer = object
    ThreadingMixIn = object


def current_os_key():
    if sys.platform == "win32":
        return "win"
    if sys.platform == "darwin":
        return "mac"
    return "linux"


def parse_path_mappings(raw):
    """Parse list or newline-separated 'win|mac|linux' mapping rows."""
    if not raw:
        return []
    if isinstance(raw, list):
        return [r for r in raw if isinstance(r, dict)]
    out = []
    for line in str(raw).splitlines():
        parts = [p.strip().replace("\\", "/") for p in line.split("|")]
        if len(parts) >= 2:
            out.append({
                "win": parts[0] if len(parts) > 0 else "",
                "mac": parts[1] if len(parts) > 1 else "",
                "linux": parts[2] if len(parts) > 2 else "",
            })
    return out


def translate_path_for_os(path, mappings, target_os=None):
    """Translate a file path from any configured OS prefix to target_os prefix."""
    if not path:
        return path
    tgt = target_os or current_os_key()
    norm = str(path).replace("\\", "/")
    rows = parse_path_mappings(mappings)
    for row in rows:
        dst_pref = (row.get(tgt) or "").replace("\\", "/").rstrip("/")
        if not dst_pref:
            continue
        for src_key in ("win", "mac", "linux"):
            src_pref = (row.get(src_key) or "").replace("\\", "/").rstrip("/")
            if not src_pref:
                continue
            matched = (
                norm.lower().startswith(src_pref.lower() + "/") or norm.lower() == src_pref.lower()
                if src_key == "win"
                else norm.startswith(src_pref + "/") or norm == src_pref
            )
            if matched:
                rest = norm[len(src_pref):].lstrip("/")
                return (dst_pref + "/" + rest) if rest else dst_pref
    return path


def remap_nuke_script_paths_in_memory(nuke_mod, mappings, target_os=None):
    """Remap Read/Write/ReadGeo/OCIO paths inside Nuke worker RAM without modifying the .nk file."""
    rows = parse_path_mappings(mappings)
    if not rows:
        return []
    logs = []
    try:
        nodes = nuke_mod.allNodes(recurseGroups=True)
    except TypeError:
        nodes = nuke_mod.allNodes()
    for node in nodes:
        for knob_name in ("file", "proxy", "vfield_file", "OCIO_config_path"):
            knob = node.knob(knob_name)
            if knob is None:
                continue
            try:
                val = (knob.value() or "").strip()
            except Exception:
                continue
            if not val:
                continue
            mapped = translate_path_for_os(val, rows, target_os=target_os)
            if mapped != val:
                try:
                    knob.setValue(mapped)
                    logs.append("PathMap %s.%s -> %s" % (node.fullName(), knob_name, mapped))
                except Exception:
                    pass
    return logs


def _expand_output_frame_path(pattern, frame_num, fallback_filename=""):
    """Expand %0Nd or ### sequence pattern to a concrete file path for a rendered frame."""
    pat = (pattern or "").replace("\\", "/")
    if not pat:
        return fallback_filename
    m = re.search(r"%0?(\d+)d", pat)
    if m:
        width = int(m.group(1))
        return pat[:m.start()] + ("%0*d" % (width, int(frame_num))) + pat[m.end():]
    if "%d" in pat:
        return pat.replace("%d", str(int(frame_num)))
    m_hash = re.search(r"(#+)", pat)
    if m_hash:
        width = len(m_hash.group(1))
        return pat[:m_hash.start()] + ("%0*d" % (width, int(frame_num))) + pat[m_hash.end():]
    if fallback_filename:
        parent = os.path.dirname(pat)
        return os.path.join(parent, fallback_filename) if parent else fallback_filename
    return pat


def _atomic_replace(src, dst):
    """Replace dst with src atomically (Python 2.7 + Python 3 compatible)."""
    if hasattr(os, "replace"):
        os.replace(src, dst)
        return
    if os.path.isfile(dst):
        os.remove(dst)
    os.rename(src, dst)


def _guess_local_ip():
    try:
        s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        s.settimeout(0.3)
        s.connect(("8.8.8.8", 80))
        ip = s.getsockname()[0]
        s.close()
        return ip
    except Exception:
        return "127.0.0.1"


def scan_lan_nodes(udp_port=8791, http_port=8792, timeout=1.2, probe_subnet=True):
    """Discover TRender+ Slaves and TRender+ GUI nodes on LAN via UDP broadcast + /24 HTTP /ping probe."""
    found = {}
    lock = threading.Lock()

    def _add_profile(prof, fallback_ip=""):
        if not isinstance(prof, dict):
            return
        ip = str(prof.get("ip") or fallback_ip or "")
        port = int(prof.get("port") or http_port)
        nid = str(prof.get("node_id") or ("%s:%d" % (ip, port)))
        prof["ip"] = ip or prof.get("ip", "")
        prof["port"] = port
        prof["online"] = True
        with lock:
            prev = found.get(nid, {})
            enabled = prev.get("enabled", True)
            prof["enabled"] = enabled
            found[nid] = prof

    # 1) UDP Broadcast discovery
    local_ip = _guess_local_ip()
    parts = local_ip.split(".")
    bcast_targets = ["255.255.255.255", "127.0.0.1"]
    if len(parts) == 4:
        bcast_targets.append("%s.%s.%s.255" % (parts[0], parts[1], parts[2]))
    try:
        sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        sock.setsockopt(socket.SOL_SOCKET, socket.SO_BROADCAST, 1)
        sock.settimeout(0.2)
        payload = json.dumps({"type": "TRENDER_DISCOVER"}).encode("utf-8")
        for tgt in bcast_targets:
            try:
                sock.sendto(payload, (tgt, int(udp_port)))
            except OSError:
                pass
        deadline = time.time() + float(timeout)
        while time.time() < deadline:
            try:
                data, addr = sock.recvfrom(8192)
                msg = json.loads(data.decode("utf-8", errors="replace"))
                if msg.get("type") == "TRENDER_SLAVE_HELLO":
                    _add_profile(msg.get("profile"), fallback_ip=addr[0])
            except socket.timeout:
                continue
            except Exception:
                continue
        sock.close()
    except Exception:
        pass

    # 2) Fast /24 HTTP /ping probe fallback (catches nodes across UDP-filtered LANs + localhost)
    if probe_subnet and os.environ.get("TRENDER_TEST_RUN", "") == "":
        hosts = ["127.0.0.1"]
        if len(parts) == 4 and parts[0] != "127":
            prefix = "%s.%s.%s." % (parts[0], parts[1], parts[2])
            for last in range(1, 255):
                cand = prefix + str(last)
                if cand not in hosts:
                    hosts.append(cand)
        idx_lock = threading.Lock()
        cursor = [0]

        def _probe_worker():
            while True:
                with idx_lock:
                    i = cursor[0]
                    cursor[0] += 1
                if i >= len(hosts):
                    return
                ip = hosts[i]
                try:
                    req = Request("http://%s:%d/ping" % (ip, int(http_port)))
                    resp = urlopen(req, timeout=0.22)
                    data = json.loads(resp.read().decode("utf-8", errors="replace"))
                    if data.get("ok") and isinstance(data.get("profile"), dict):
                        _add_profile(data["profile"], fallback_ip=ip)
                except Exception:
                    pass

        threads = [threading.Thread(target=_probe_worker) for _ in range(min(32, len(hosts)))]
        for t in threads:
            t.daemon = True
            t.start()
        for t in threads:
            t.join(timeout=float(timeout) + 0.5)

    return sorted(found.values(), key=lambda x: str(x.get("name", "")).lower())


class _ThreadingHTTPServer(ThreadingMixIn, HTTPServer):
    daemon_threads = True
    allow_reuse_address = True


class FarmMasterServer(object):
    """Lightweight LAN HTTP/JSON Master coordinator for TRender+ Farm Nodes."""

    def __init__(self, host="0.0.0.0", port=8790, token=None):
        self.host = host
        self.port = int(port)
        self.token = token or secrets.token_hex(12)
        self.nodes = {}  # node_id -> {id, name, os, ip, port, cpu, ram, ram_gb, nuke_version, enabled, last_seen, current_job, source}
        self.jobs = {}  # job_id -> {job_id, snapshot_path, write_outputs, frames, opts, on_frame, on_complete, on_fail}
        self.pending_chunks = []  # [{job_id, script, write, frames, nuke_version, chunk_id}]
        self.active_chunks = {}  # chunk_id -> {node_id, claimed_at, ...}
        self.completed_chunks = []
        self._lock = threading.Lock()
        self._server = None
        self._thread = None

    def upsert_discovered_nodes(self, profiles):
        now = time.time()
        with self._lock:
            for p in (profiles or []):
                nid = str(p.get("node_id") or ("%s:%s" % (p.get("ip", ""), p.get("port", 8792))))
                prev = self.nodes.get(nid, {})
                item = dict(p)
                item["node_id"] = nid
                item["enabled"] = prev.get("enabled", p.get("enabled", True))
                item["last_seen"] = now
                self.nodes[nid] = item

    def register_job(self, job_id, snapshot_path, write_outputs, frames=None, opts=None,
                     on_frame=None, on_complete=None, on_fail=None):
        with self._lock:
            self.jobs[str(job_id)] = {
                "job_id": str(job_id),
                "snapshot_path": str(snapshot_path),
                "write_outputs": dict(write_outputs or {}),
                "frames": list(frames or []),
                "opts": dict(opts or {}),
                "on_frame": on_frame,
                "on_complete": on_complete,
                "on_fail": on_fail,
            }

    def enqueue_chunk(self, job_id, script, write_name, frames, nuke_version=""):
        cid = "%s:%s:%s" % (job_id, write_name, frames[0] if frames else 0)
        with self._lock:
            self.pending_chunks.append({
                "chunk_id": cid,
                "job_id": job_id,
                "script": script,
                "write": write_name,
                "frames": list(frames),
                "nuke_version": nuke_version,
            })
        return cid

    def dispatch_job_to_slaves(self, job_id, slave_nodes, snapshot_path, write_outputs, frames,
                               chunk_size=10, master_url="", nuke_version="", opts=None,
                               on_frame=None, on_complete=None, on_fail=None):
        """Distribute chunks across selected Farm Slaves; slaves render to local temp and upload frames back."""
        jid = str(job_id)
        self.register_job(
            jid, snapshot_path, write_outputs, frames=frames, opts=opts,
            on_frame=on_frame, on_complete=on_complete, on_fail=on_fail,
        )
        writes = list(write_outputs.keys()) or ["Write1"]
        step = max(1, int(chunk_size or 10))
        all_frames = list(frames or [])
        chunks = []
        for i in range(0, len(all_frames), step):
            sub = all_frames[i:i + step]
            cid = "%s:%s:%d" % (jid, writes[0], sub[0])
            ch = {
                "chunk_id": cid,
                "job_id": jid,
                "writes": writes,
                "write_outputs": dict(write_outputs),
                "frames": sub,
                "nuke_version": nuke_version,
                "opts": dict(opts or {}),
                "master_url": master_url.rstrip("/"),
                "token": self.token,
            }
            chunks.append(ch)
        with self._lock:
            for ch in chunks:
                self.pending_chunks.append(ch)

        selected = [dict(n) for n in (slave_nodes or []) if n.get("ip") and n.get("port")]

        def _dispatcher():
            while True:
                dispatched_any = False
                with self._lock:
                    job_pending = [c for c in self.pending_chunks if c.get("job_id") == jid]
                    job_active = [c for c in self.active_chunks.values() if c.get("job_id") == jid]
                if not job_pending and not job_active:
                    if on_complete:
                        try:
                            on_complete({"job_id": jid, "done": True})
                        except Exception:
                            pass
                    return
                for node in selected:
                    nid = str(node.get("node_id") or "")
                    with self._lock:
                        cur_node = self.nodes.get(nid, node)
                        if not cur_node.get("enabled", True):
                            continue
                        already_busy = any(c.get("node_id") == nid for c in self.active_chunks.values())
                        if already_busy:
                            continue
                        idx = next((i for i, c in enumerate(self.pending_chunks) if c.get("job_id") == jid), -1)
                        if idx < 0:
                            break
                        ch = self.pending_chunks.pop(idx)
                        ch["node_id"] = nid
                        ch["claimed_at"] = time.time()
                        self.active_chunks[ch["chunk_id"]] = ch
                    url = "http://%s:%d/render-chunk" % (node["ip"], int(node["port"]))
                    try:
                        req = Request(
                            url,
                            data=json.dumps(ch).encode("utf-8"),
                            headers={"Content-Type": "application/json", "X-TRender-Token": self.token},
                        )
                        urlopen(req, timeout=5.0).read()
                        dispatched_any = True
                    except Exception:
                        with self._lock:
                            self.active_chunks.pop(ch["chunk_id"], None)
                            ch.pop("node_id", None)
                            self.pending_chunks.insert(0, ch)
                time.sleep(0.25 if dispatched_any else 0.8)

        t = threading.Thread(target=_dispatcher)
        t.daemon = True
        t.start()
        return len(chunks)

    def set_node_enabled(self, node_id, enabled):
        with self._lock:
            if node_id in self.nodes:
                self.nodes[node_id]["enabled"] = bool(enabled)
                return True
        return False

    def snapshot_nodes(self, stale_secs=60.0):
        now = time.time()
        with self._lock:
            out = []
            for n in self.nodes.values():
                item = dict(n)
                item["online"] = (now - item.get("last_seen", 0)) <= stale_secs
                out.append(item)
            return sorted(out, key=lambda x: str(x.get("name", "")).lower())

    def _handle_upload_frame(self, job_id, write_name, frame_num, filename, raw_bytes):
        with self._lock:
            job = self.jobs.get(str(job_id))
        if not job:
            return 404, {"ok": False, "error": "unknown job_id"}
        write_outputs = job.get("write_outputs") or {}
        pat = write_outputs.get(write_name) or (list(write_outputs.values())[0] if write_outputs else "")
        if not pat:
            return 400, {"ok": False, "error": "no write output registered"}
        dest_path = _expand_output_frame_path(pat, frame_num, fallback_filename=filename)
        dest_dir = os.path.dirname(dest_path)
        if dest_dir and not os.path.isdir(dest_dir):
            try:
                os.makedirs(dest_dir)
            except OSError:
                pass
        tmp_path = "%s.tmp.%d.%d" % (dest_path, os.getpid(), threading.get_ident())
        with open(tmp_path, "wb") as f:
            f.write(raw_bytes)
        _atomic_replace(tmp_path, dest_path)
        cb = job.get("on_frame")
        if cb:
            try:
                cb(write_name, int(frame_num), dest_path)
            except Exception:
                pass
        return 200, {"ok": True, "path": dest_path, "bytes": len(raw_bytes)}

    def start(self):
        master = self

        class _Handler(BaseHTTPRequestHandler):
            def log_message(self, format, *args):
                return

            def _auth_ok(self):
                hdr = self.headers.get("Authorization", "")
                tok = hdr[7:].strip() if hdr.startswith("Bearer ") else self.headers.get("X-TRender-Token", "").strip()
                return bool(master.token) and secrets.compare_digest(tok, master.token)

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
                if n <= 0 or n > 1048576:
                    return {}
                raw = self.rfile.read(n).decode("utf-8", errors="replace")
                return json.loads(raw) if raw.strip() else {}

            def do_GET(self):
                if not self._auth_ok():
                    return self._send(401, {"ok": False})
                if self.path == "/ping":
                    return self._send(200, {"ok": True, "nodes": master.snapshot_nodes(), "pending": len(master.pending_chunks)})
                m_snap = re.match(r"^/farm/job/([^/]+)/snapshot\.nk$", self.path)
                if m_snap:
                    jid = m_snap.group(1)
                    with master._lock:
                        job = master.jobs.get(jid)
                    snap = job.get("snapshot_path") if job else ""
                    if not snap or not os.path.isfile(snap):
                        return self._send(404, {"ok": False, "error": "snapshot not found"})
                    with open(snap, "rb") as f:
                        raw = f.read()
                    self.send_response(200)
                    self.send_header("Content-Type", "application/octet-stream")
                    self.send_header("Content-Length", str(len(raw)))
                    self.end_headers()
                    self.wfile.write(raw)
                    return
                return self._send(404, {"ok": False})

            def do_POST(self):
                if not self._auth_ok():
                    return self._send(401, {"ok": False})
                m_up = re.match(r"^/farm/job/([^/]+)/upload-frame$", self.path)
                if m_up:
                    jid = m_up.group(1)
                    write_name = self.headers.get("X-Write-Name", "Write1")
                    try:
                        frame_num = int(self.headers.get("X-Frame", "1"))
                    except ValueError:
                        frame_num = 1
                    filename = self.headers.get("X-Filename", "")
                    try:
                        n = int(self.headers.get("Content-Length", "0") or "0")
                    except ValueError:
                        n = 0
                    if n < 0 or n > 536870912:
                        return self._send(400, {"ok": False, "error": "invalid content-length"})
                    raw_bytes = self.rfile.read(n) if n > 0 else b""
                    code, res = master._handle_upload_frame(jid, write_name, frame_num, filename, raw_bytes)
                    return self._send(code, res)
                b = self._body()
                if self.path in ("/node/register", "/node/heartbeat"):
                    nid = str(b.get("node_id") or b.get("name") or self.client_address[0])
                    with master._lock:
                        prev = master.nodes.get(nid, {})
                        master.nodes[nid] = {
                            "node_id": nid,
                            "name": b.get("name", nid),
                            "os": b.get("os", "unknown"),
                            "ip": self.client_address[0],
                            "port": int(b.get("port", prev.get("port", 8792))),
                            "cpu": float(b.get("cpu", 0)),
                            "ram": float(b.get("ram", 0)),
                            "ram_gb": int(b.get("ram_gb", 0)),
                            "nuke_version": b.get("nuke_version", "-"),
                            "source": b.get("source", "slave_service"),
                            "enabled": prev.get("enabled", True),
                            "current_job": b.get("current_job", ""),
                            "last_seen": time.time(),
                        }
                    return self._send(200, {"ok": True, "enabled": master.nodes[nid]["enabled"]})
                if self.path == "/chunk/claim":
                    nid = str(b.get("node_id") or "")
                    with master._lock:
                        node = master.nodes.get(nid)
                        if node and not node.get("enabled", True):
                            return self._send(200, {"ok": True, "chunk": None, "disabled": True})
                        if not master.pending_chunks:
                            return self._send(200, {"ok": True, "chunk": None})
                        ch = master.pending_chunks.pop(0)
                        ch["node_id"] = nid
                        ch["claimed_at"] = time.time()
                        master.active_chunks[ch["chunk_id"]] = ch
                    return self._send(200, {"ok": True, "chunk": ch})
                if self.path == "/chunk/complete":
                    cid = str(b.get("chunk_id") or "")
                    with master._lock:
                        ch = master.active_chunks.pop(cid, None)
                        if ch:
                            master.completed_chunks.append(ch)
                    return self._send(200, {"ok": True})
                if self.path == "/chunk/fail":
                    cid = str(b.get("chunk_id") or "")
                    with master._lock:
                        ch = master.active_chunks.pop(cid, None)
                        if ch:
                            ch.pop("node_id", None)
                            master.pending_chunks.insert(0, ch)  # auto-failover back to queue
                        jid = ch.get("job_id") if ch else str(b.get("job_id") or "")
                        job = master.jobs.get(jid)
                    if job and job.get("on_fail"):
                        try:
                            job["on_fail"](cid, b.get("error", ""))
                        except Exception:
                            pass
                    return self._send(200, {"ok": True})
                return self._send(404, {"ok": False})

        self._server = _ThreadingHTTPServer((self.host, self.port), _Handler)
        self.port = self._server.server_address[1]
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()
        return self.port

    def stop(self):
        if self._server:
            try:
                self._server.shutdown()
                self._server.server_close()
            except Exception:
                pass
            self._server = None
