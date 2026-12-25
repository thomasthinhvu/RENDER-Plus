# -*- coding: utf-8 -*-
"""Standalone Lightweight LAN Render Farm Node for TRender+ (Windows / macOS / Linux).

Usage:
    python trender_node.py --master http://192.168.1.10:8790 --token <TOKEN>
"""

import argparse
import json
import os
import platform
import socket
import subprocess
import sys
import time
import urllib.request

try:
    import psutil
except ImportError:
    psutil = None

import trender_farm
import trender_paths


def _post_json(master_url, token, path, payload, timeout=5.0):
    url = master_url.rstrip("/") + path
    data = json.dumps(payload).encode("utf-8")
    headers = {"Content-Type": "application/json", "Authorization": "Bearer %s" % token}
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    req = urllib.request.Request(url, data=data, headers=headers, method="POST")
    with opener.open(req, timeout=timeout) as resp:
        raw = resp.read().decode("utf-8", errors="replace")
        return json.loads(raw) if raw.strip() else {}


def collect_node_metrics(node_id, current_job=""):
    cpu = float(psutil.cpu_percent(interval=None)) if psutil else 0.0
    ram = float(psutil.virtual_memory().percent) if psutil else 0.0
    return {
        "node_id": node_id,
        "name": socket.gethostname(),
        "os": "%s (%s)" % (trender_farm.current_os_key(), platform.release()),
        "cpu": cpu,
        "ram": ram,
        "gpu": 0.0,
        "vram": 0.0,
        "temp": 0.0,
        "current_job": current_job,
    }


def run_node_loop(master_url, token, mappings=None, poll_secs=3.0):
    node_id = "%s-%s" % (socket.gethostname(), trender_farm.current_os_key())
    exes = trender_paths.discover_nuke_executables()
    nuke_exe = exes[0] if exes else ""
    print("TRender+ Farm Node [%s] connecting to %s (Nuke: %s)" % (node_id, master_url, nuke_exe or "none"))
    while True:
        try:
            hb = _post_json(master_url, token, "/node/heartbeat", collect_node_metrics(node_id))
            if hb.get("enabled", True):
                claim = _post_json(master_url, token, "/node/claim", {"node_id": node_id})
                chunk = claim.get("chunk")
                if chunk and nuke_exe:
                    cid = chunk["chunk_id"]
                    script = trender_farm.translate_path_for_os(chunk["script"], mappings or [])
                    frames = chunk.get("frames") or []
                    fr_arg = "%d-%d" % (min(frames), max(frames)) if frames else "1-1"
                    cmd = [nuke_exe, "-x", "-F", fr_arg]
                    if chunk.get("write"):
                        cmd.extend(["-X", chunk["write"]])
                    cmd.append(script)
                    r = subprocess.run(cmd)
                    _post_json(master_url, token, "/chunk/complete" if r.returncode == 0 else "/chunk/fail", {"chunk_id": cid, "node_id": node_id})
                    continue
        except KeyboardInterrupt:
            break
        except Exception as exc:
            print("Farm node heartbeat/claim error:", exc)
        time.sleep(poll_secs)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description="TRender+ Farm Node")
    p.add_argument("--master", required=True, help="Master URL, e.g. http://192.168.1.10:8790")
    p.add_argument("--token", required=True, help="Farm auth token")
    p.add_argument("--poll", type=float, default=3.0)
    a = p.parse_args()
    run_node_loop(a.master, a.token, poll_secs=a.poll)
