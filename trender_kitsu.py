# -*- coding: utf-8 -*-
"""Data Kitsu Tools IPC bridge & Kitsu auto-status updater for TRender+.

Features:
1. Publish shots directly into Data Kitsu Tools (Kitsu-Data-tools2.0) shotlist:
   - Sends immediately over localhost TCP IPC if Data Kitsu Tools is running.
   - Otherwise launches Data Kitsu Tools with --add-shots <json>.
2. Auto-update Kitsu task status & comment when a render finishes:
   - Inherits session/tokens from Data Kitsu Tools (%APPDATA%/Data Kitsu Tools/session.json)
     or uses TRender+'s own Kitsu settings.
   - *prep* -> column "Prepare" -> status "WIP (ĐagLàm💪)" + comment = shot folder path.
   - *comp* -> column "Compositing" -> status "WIP (ĐagLàm💪)" + comment = shot folder path.
"""

import json
import os
import re
import shutil
import socket
import ssl
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

import trender_paths

_VER_DIR_RE = re.compile(r"^v\d+$", re.IGNORECASE)
_VER_SUFFIX_RE = re.compile(r"(?:[_\-\s]+(?:comp|prep|roto|paint|precomp|render|v\d+).*)$", re.IGNORECASE)
_POSTED_COMMENTS = set()
_POSTED_LOCK = threading.Lock()


def _norm_comment_path(text):
    return str(text or "").strip().replace("\\", "/").rstrip("/").lower()


def has_duplicate_comment(comments, comment_path):
    """Return True if comments list already contains an entry with the same normalized path."""
    target = _norm_comment_path(comment_path)
    if not target:
        return False
    for c in (comments or []):
        if not isinstance(c, dict):
            continue
        body = _norm_comment_path(c.get("text") or c.get("comment") or "")
        if body == target:
            return True
    return False


# ----------------------------------------------------------------------
# Data Kitsu Tools discovery & IPC publish
# ----------------------------------------------------------------------
def find_kitsu_tools_dir(saved_dir=""):
    """Locate Kitsu-Data-tools2.0 folder (saved setting or sibling folder)."""
    candidates = []
    if saved_dir:
        candidates.append(Path(saved_dir))
    env_dir = os.environ.get("KITSU_DATA_TOOLS_DIR", "").strip()
    if env_dir:
        candidates.append(Path(env_dir))
    candidates.append(trender_paths.APP_ROOT.parent / "Kitsu-Data-tools2.0")
    candidates.append(Path.home() / ".nuke" / "nuke" / "apps" / "VIBE_CODE" / "Kitsu-Data-tools2.0")

    for cand in candidates:
        try:
            if (cand / "data_kitsu_tools.py").is_file():
                return str(cand.resolve())
        except OSError:
            pass
    return ""


def _dkt_ipc_file(tools_dir):
    return os.path.join(tools_dir, ".ipc_port.json")


def _send_ipc_shots(tools_dir, shot_items, timeout=1.5):
    ipc_path = _dkt_ipc_file(tools_dir)
    if not os.path.isfile(ipc_path):
        return False
    try:
        info = json.loads(Path(ipc_path).read_text(encoding="utf-8"))
        port = int(info.get("port") or 0)
        if not port:
            return False
        payload = json.dumps({"action": "add_shots", "shots": shot_items}, ensure_ascii=False).encode("utf-8") + b"\n"
        with socket.create_connection(("127.0.0.1", port), timeout=timeout) as sock:
            sock.sendall(payload)
            sock.settimeout(3.0)
            reply = sock.recv(256)
            return reply.startswith(b"OK")
    except Exception:
        try:
            os.remove(ipc_path)
        except OSError:
            pass
        return False


def _find_dkt_python(tools_dir):
    # 1. Prefer project-local virtualenv if present
    for rel in (
        ("Scripts", "pythonw.exe"),
        ("Scripts", "python.exe"),
        ("bin", "python3"),
        ("bin", "python"),
    ):
        cand = os.path.join(tools_dir, ".venv", *rel)
        if os.path.isfile(cand):
            return cand

    # 2. If not running inside Nuke, reuse current Python (preferring pythonw.exe on Windows)
    if sys.executable and "nuke" not in os.path.basename(sys.executable).lower():
        if sys.platform == "win32":
            pyw = os.path.join(os.path.dirname(sys.executable), "pythonw.exe")
            if os.path.isfile(pyw):
                return pyw
        return sys.executable

    # 3. Search PATH: prefer standard installs, fall back to Microsoft Store WindowsApps Python
    names = ("pythonw", "python", "python3", "pyw", "py") if sys.platform == "win32" else ("python3", "python")
    fallback_store = ""
    for name in names:
        found = shutil.which(name)
        if not found:
            continue
        if "windowsapps" not in found.lower():
            return found
        if not fallback_store:
            fallback_store = found
    return fallback_store or sys.executable


def _clean_launch_env():
    """Strip Nuke's Python/Qt environment overrides so external PySide6 starts cleanly."""
    env = os.environ.copy()
    for key in (
        "PYTHONHOME",
        "PYTHONPATH",
        "PYTHONNOUSERSITE",
        "QT_PLUGIN_PATH",
        "QT_QPA_PLATFORM_PLUGIN_PATH",
        "QML2_IMPORT_PATH",
        "QML_IMPORT_PATH",
        "QT_API",
        "PYSIDE_DESIGNER_PLUGINS",
    ):
        env.pop(key, None)
    return env


def publish_shots_to_kitsu_tools(shot_items, kitsu_tools_dir=""):
    """Send shots to running Data Kitsu Tools or launch it with --add-shots.

    Returns (mode, detail) where mode is "sent" | "launched" | "error".
    """
    tools_dir = find_kitsu_tools_dir(kitsu_tools_dir)
    if not tools_dir:
        return "error", "Data Kitsu Tools folder not found. Set it in Settings."

    if _send_ipc_shots(tools_dir, shot_items):
        return "sent", "Sent %d shot(s) to Data Kitsu Tools." % len(shot_items)

    logs_dir = Path(tools_dir) / "run_logs"
    logs_dir.mkdir(parents=True, exist_ok=True)
    fd, tmp_json = tempfile.mkstemp(prefix="trd_publish_", suffix=".json", dir=str(logs_dir))
    os.close(fd)
    Path(tmp_json).write_text(json.dumps({"shots": shot_items}, indent=2, ensure_ascii=False), encoding="utf-8")

    app_py = os.path.join(tools_dir, "data_kitsu_tools.py")
    py_exe = _find_dkt_python(tools_dir)
    base_py = os.path.splitext(os.path.basename(py_exe))[0].lower()
    cmd = [py_exe, "-3", app_py, "--add-shots", tmp_json] if base_py in ("py", "pyw") else [py_exe, app_py, "--add-shots", tmp_json]
    kwargs = {"cwd": tools_dir, "env": _clean_launch_env()}
    if sys.platform == "win32":
        kwargs["creationflags"] = (
            getattr(subprocess, "CREATE_NEW_PROCESS_GROUP", 0)
            | getattr(subprocess, "DETACHED_PROCESS", 0x00000008)
        )
    else:
        kwargs["start_new_session"] = True
    try:
        subprocess.Popen(cmd, **kwargs)
        return "launched", "Launched Data Kitsu Tools with %d shot(s)." % len(shot_items)
    except Exception as exc:
        return "error", "Could not launch Data Kitsu Tools: %s" % exc


# ----------------------------------------------------------------------
# Shot name & department suffix extraction
# ----------------------------------------------------------------------
def extract_shot_info(output_path="", script_path=""):
    """Derive canonical shot name and shot folder from output_path / script_path.

    Mirrors Data Kitsu Tools' parse_nuke_write_shots() hierarchy logic.
    """
    raw = (output_path or script_path or "").strip().replace("\\", "/")
    if not raw:
        return {"name": "", "shot_dir": "", "copy_from": ""}
    p = Path(raw)
    parent = p.parent
    grandparent = parent.parent
    parent_name = parent.name
    gp_name = grandparent.name

    if gp_name and (
        _VER_DIR_RE.match(parent_name)
        or parent_name.lower().startswith(gp_name.lower() + "_")
        or parent_name.lower().startswith(gp_name.lower() + "-")
    ):
        shot_name = gp_name
        shot_dir = grandparent
    else:
        shot_name = _VER_SUFFIX_RE.sub("", parent_name) or p.stem.split(".")[0]
        shot_dir = parent

    return {
        "name": shot_name.strip(),
        "shot_dir": str(shot_dir),
        "output_dir": str(parent),
        "copy_from": str(shot_dir.parent) if shot_dir.parent else str(shot_dir),
    }


def detect_department_rule(script_path="", output_path="", settings=None):
    """Determine (task_type, target_status) from *prep* or *comp* suffix/tokens.

    Prioritizes filename/script stem over parent folder names.
    Returns (task_type, target_status) or (None, None) when neither matches.
    """
    cfg = settings or {}
    prep_task = str(cfg.get("kitsu_prep_task") or "Prepare").strip()
    prep_status = str(cfg.get("kitsu_prep_status") or "WIP (ĐagLàm💪)").strip()
    comp_task = str(cfg.get("kitsu_comp_task") or "Compositing").strip()
    comp_status = str(cfg.get("kitsu_comp_status") or "WIP (ĐagLàm💪)").strip()

    candidates = [
        Path(output_path).name if output_path else "",
        Path(script_path).stem if script_path else "",
        Path(output_path).parent.name if output_path else "",
        output_path or "",
        script_path or "",
    ]
    for text in candidates:
        low = text.lower()
        if not low:
            continue
        has_prep = "prep" in low
        has_comp = "comp" in low
        if has_prep and not has_comp:
            return prep_task, prep_status
        if has_comp and not has_prep:
            return comp_task, comp_status
        if has_prep and has_comp:
            # Whichever appears later (closer to suffix) wins
            return (prep_task, prep_status) if low.rfind("prep") > low.rfind("comp") else (comp_task, comp_status)
    return None, None


# ----------------------------------------------------------------------
# Data Kitsu Tools session reader & lightweight Kitsu REST client
# ----------------------------------------------------------------------
def dkt_session_file():
    """Locate Data Kitsu Tools' session.json across Windows / macOS / Linux."""
    if sys.platform == "win32":
        base = os.environ.get("LOCALAPPDATA") or os.environ.get("APPDATA") or str(Path.home() / "AppData" / "Local")
        for root in (os.environ.get("LOCALAPPDATA"), os.environ.get("APPDATA")):
            if root:
                p = Path(root) / "Data Kitsu Tools" / "session.json"
                if p.is_file():
                    return p
        return Path(base) / "Data Kitsu Tools" / "session.json"
    if sys.platform == "darwin":
        return Path.home() / "Library" / "Application Support" / "Data Kitsu Tools" / "session.json"
    return Path.home() / ".local" / "share" / "Data Kitsu Tools" / "session.json"


def _probe_kitsu_docker_session(timeout=0.08):
    """Query KITSU DOCKER's local SSO endpoint if running; return session dict or None."""
    url = os.environ.get("KITSU_DOCKER_SESSION_URL", "").strip() or "http://127.0.0.1:47900/api/kitsu/session"
    try:
        req = urllib.request.Request(url, method="GET")
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        with opener.open(req, timeout=timeout) as resp:
            if resp.status != 200:
                return None
            data = json.loads(resp.read().decode("utf-8", errors="replace"))
            if isinstance(data, dict) and data.get("authenticated") and data.get("gateway_api_url"):
                return {
                    "kitsu_url": str(data["gateway_api_url"]).strip(),
                    "kitsu_token": str(data.get("access_token") or "").strip(),
                    "kitsu_refresh_token": str(data.get("refresh_token") or "").strip(),
                    "kitsu_verify_ssl": True,
                    "kitsu_project_id": str(data.get("active_project_id") or "").strip(),
                    "kitsu_project_name": str(data.get("active_project_name") or "").strip(),
                }
    except Exception:
        pass
    return None


def read_dkt_session():
    """Extract Kitsu connection config & tokens from KITSU DOCKER SSO or Data Kitsu Tools session.json."""
    sso = _probe_kitsu_docker_session()
    if sso:
        return sso
    p = dkt_session_file()
    if not p.is_file():
        return {}
    try:
        data = json.loads(p.read_text(encoding="utf-8"))
        k = data.get("kitsu") or {}
        return {
            "kitsu_url": str(k.get("url") or "").strip(),
            "kitsu_token": str(k.get("access_token") or "").strip(),
            "kitsu_refresh_token": str(k.get("refresh_token") or "").strip(),
            "kitsu_verify_ssl": bool(k.get("verify_ssl", True)),
            "kitsu_project_id": str(data.get("kitsu_project_id") or k.get("project_id") or "").strip(),
            "kitsu_project_name": str(k.get("project_name") or "").strip(),
        }
    except Exception:
        return {}


def normalize_api_url(url):
    cleaned = (url or "").strip().rstrip("/\\")
    if not cleaned:
        return ""
    if not cleaned.startswith(("http://", "https://")):
        cleaned = "https://" + cleaned
    if not cleaned.endswith("/api"):
        cleaned += "/api"
    return cleaned


def match_kitsu_status(statuses, target):
    """Find status dict matching 'WIP (ĐagLàm💪)' by full name, short_name, or parenthetical parts."""
    def norm(s):
        return "".join(ch.lower() for ch in str(s or "") if not ch.isspace())

    tokens = [target]
    m = re.match(r"^\s*([^(]+?)\s*\(([^)]+)\)\s*$", str(target or ""))
    if m:
        tokens.extend([m.group(1).strip(), m.group(2).strip()])

    for tok in tokens:
        wanted = norm(tok)
        if not wanted:
            continue
        for st in statuses:
            if norm(st.get("name")) == wanted or norm(st.get("short_name")) == wanted:
                return st
    for tok in tokens:
        wanted = norm(tok)
        if not wanted:
            continue
        for st in statuses:
            if wanted in norm(st.get("name")) or wanted in norm(st.get("short_name")):
                return st
    return None


class KitsuRestClient:
    """Minimal stdlib Kitsu REST client for TRender+."""

    def __init__(self, url, access_token="", refresh_token="", verify_ssl=True, timeout=15.0):
        self.api_url = normalize_api_url(url)
        self.access_token = access_token or ""
        self.refresh_token = refresh_token or ""
        self.verify_ssl = verify_ssl
        self.timeout = timeout

    def _ssl_ctx(self):
        if self.verify_ssl:
            return None
        ctx = ssl.create_default_context()
        ctx.check_hostname = False
        ctx.verify_mode = ssl.CERT_NONE
        return ctx

    def _request(self, method, path, payload=None, use_auth=True):
        if not self.api_url:
            raise RuntimeError("Kitsu URL is not configured.")
        url = "%s/%s" % (self.api_url, path.lstrip("/"))
        headers = {"Accept": "application/json", "User-Agent": "TRenderPlus/1.11"}
        if use_auth and self.access_token:
            headers["Authorization"] = "Bearer %s" % self.access_token
        body = None
        if payload is not None:
            body = json.dumps(payload).encode("utf-8")
            headers["Content-Type"] = "application/json"
        req = urllib.request.Request(url, data=body, headers=headers, method=method)
        opener = urllib.request.build_opener(
            urllib.request.ProxyHandler({}),
            urllib.request.HTTPSHandler(context=self._ssl_ctx()),
        )
        try:
            with opener.open(req, timeout=self.timeout) as resp:
                raw = resp.read().decode("utf-8", errors="replace")
                return json.loads(raw) if raw.strip() else {}
        except urllib.error.HTTPError as exc:
            if exc.code == 401 and use_auth and self.refresh_token and self._refresh():
                return self._request(method, path, payload=payload, use_auth=use_auth)
            raw = exc.read().decode("utf-8", errors="replace")
            raise RuntimeError("Kitsu HTTP %d: %s" % (exc.code, raw[:200] or exc.reason))

    def _refresh(self):
        try:
            url = "%s/auth/refresh-token" % self.api_url
            req = urllib.request.Request(url, headers={"Authorization": "Bearer %s" % self.refresh_token})
            opener = urllib.request.build_opener(
                urllib.request.ProxyHandler({}),
                urllib.request.HTTPSHandler(context=self._ssl_ctx()),
            )
            with opener.open(req, timeout=self.timeout) as resp:
                data = json.loads(resp.read().decode("utf-8", errors="replace"))
            if data.get("access_token"):
                self.access_token = data["access_token"]
                return True
        except Exception:
            pass
        return False

    def login(self, email, password):
        data = self._request("POST", "auth/login", {"email": email.strip(), "password": password}, use_auth=False)
        self.access_token = data.get("access_token") or ""
        self.refresh_token = data.get("refresh_token") or ""
        if not self.access_token:
            raise RuntimeError("Kitsu login returned no access_token.")
        return data

    def get_projects(self):
        return self._request("GET", "data/projects/open") or []

    def get_shots(self, project_id):
        pid = urllib.parse.quote(str(project_id), safe="")
        return self._request("GET", "data/projects/%s/shots" % pid) or []

    def get_task_types(self, project_id):
        pid = urllib.parse.quote(str(project_id), safe="")
        try:
            res = self._request("GET", "data/projects/%s/task-types" % pid)
            if isinstance(res, list) and res:
                return res
        except Exception:
            pass
        return self._request("GET", "data/task-types") or []

    def get_task_statuses(self, project_id):
        pid = urllib.parse.quote(str(project_id), safe="")
        try:
            res = self._request("GET", "data/projects/%s/settings/task-status" % pid)
            if isinstance(res, list) and res:
                return res
        except Exception:
            pass
        return self._request("GET", "data/task-status") or []

    def get_shot_tasks(self, shot_id):
        sid = urllib.parse.quote(str(shot_id), safe="")
        return self._request("GET", "data/shots/%s/tasks" % sid) or []

    def get_project_tasks(self, project_id):
        pid = urllib.parse.quote(str(project_id), safe="")
        try:
            return self._request("GET", "data/projects/%s/tasks" % pid) or []
        except Exception:
            return []

    def get_persons(self):
        try:
            res = self._request("GET", "data/persons") or []
            return res if isinstance(res, list) else []
        except Exception:
            return []

    def get_task_comments(self, task_id, limit=30):
        tid = urllib.parse.quote(str(task_id), safe="")
        data = self._request("GET", "data/tasks/%s/comments" % tid)
        if not isinstance(data, list):
            return []
        items = [c for c in data if isinstance(c, dict)]
        items.sort(key=lambda c: str(c.get("created_at") or ""), reverse=True)
        return items[:max(1, int(limit))]

    def add_comment(self, task_id, task_status_id, comment):
        tid = urllib.parse.quote(str(task_id), safe="")
        return self._request("POST", "actions/tasks/%s/comment" % tid, {
            "task_status_id": task_status_id,
            "comment": str(comment),
            "checklist": [],
            "links": [],
        })

    def upload_preview_file(self, comment_id, file_path):
        """Upload an MP4/PNG preview file to an existing Kitsu comment via multipart/form-data."""
        if not comment_id or not file_path or not os.path.isfile(file_path):
            return None
        cid = urllib.parse.quote(str(comment_id), safe="")
        boundary = "----TRenderBoundary%d" % int(time.time() * 1000)
        fname = os.path.basename(file_path)
        with open(file_path, "rb") as fh:
            fbytes = fh.read()
        ctype = "video/mp4" if fname.lower().endswith(".mp4") else "application/octet-stream"
        body = (
            ("--%s\r\n" % boundary).encode("ascii")
            + ('Content-Disposition: form-data; name="file"; filename="%s"\r\n' % fname).encode("utf-8")
            + ("Content-Type: %s\r\n\r\n" % ctype).encode("ascii")
            + fbytes
            + ("\r\n--%s--\r\n" % boundary).encode("ascii")
        )
        url = "%s/api/pictures/preview-files/%s" % (self.url, cid)
        headers = {
            "Content-Type": "multipart/form-data; boundary=%s" % boundary,
            "Content-Length": str(len(body)),
        }
        if self.access_token:
            headers["Authorization"] = "Bearer %s" % self.access_token
        req = urllib.request.Request(url, data=body, headers=headers, method="POST")
        ctx = None if self.verify_ssl else ssl._create_unverified_context()
        with urllib.request.urlopen(req, timeout=60, context=ctx) as resp:
            raw = resp.read().decode("utf-8", errors="replace")
            return json.loads(raw) if raw.strip() else {}


def _resolve_kitsu_config(settings):
    cfg = dict(settings or {})
    if not cfg.get("kitsu_url") or not cfg.get("kitsu_token") or not cfg.get("kitsu_project_id"):
        dkt = read_dkt_session()
        for k, v in dkt.items():
            if not cfg.get(k) and v:
                cfg[k] = v
    return cfg


def _build_authenticated_client(settings):
    cfg = _resolve_kitsu_config(settings)
    url = str(cfg.get("kitsu_url") or "").strip()
    if not url:
        raise RuntimeError("Kitsu URL is not configured (Settings -> Kitsu / Data Kitsu Tools).")
    client = KitsuRestClient(
        url=url,
        access_token=str(cfg.get("kitsu_token") or "").strip(),
        verify_ssl=bool(cfg.get("kitsu_verify_ssl", True)),
    )
    if not client.access_token and cfg.get("kitsu_email") and cfg.get("kitsu_password"):
        client.login(cfg["kitsu_email"], cfg["kitsu_password"])
    return client, cfg


def _normalize_persons(raw_persons):
    out = []
    for p in (raw_persons or []):
        if not isinstance(p, dict):
            continue
        if p.get("active") is False:
            continue
        pid = str(p.get("id") or "").strip()
        if not pid:
            continue
        full = str(p.get("full_name") or "").strip()
        if not full:
            full = ("%s %s" % (p.get("first_name") or "", p.get("last_name") or "")).strip()
        email = str(p.get("email") or "").strip()
        label = full or email or pid
        if email and full and email.lower() not in full.lower():
            label = "%s (%s)" % (full, email)
        out.append({"id": pid, "name": label, "email": email})
    out.sort(key=lambda x: x["name"].lower())
    return out


def _task_assignee_ids(task):
    ids = set()
    for a in (task.get("assignees") or []):
        if isinstance(a, dict):
            val = str(a.get("id") or a.get("person_id") or "").strip()
        else:
            val = str(a or "").strip()
        if val:
            ids.add(val)
    for k in ("assignee_id", "person_id"):
        val = str(task.get(k) or "").strip()
        if val:
            ids.add(val)
    return ids


def fetch_kitsu_filter_options(settings, project_id=""):
    """Fetch open Kitsu projects, task types, persons (artists), and task statuses for Batch Shot filtering."""
    client, cfg = _build_authenticated_client(settings)
    projects = client.get_projects()
    pid = str(project_id or cfg.get("kitsu_project_id") or "")
    if not pid and projects:
        pid = str(projects[0].get("id") or "")
    task_types = client.get_task_types(pid) if pid else []
    statuses = client.get_task_statuses(pid) if pid else []
    persons = _normalize_persons(client.get_persons())
    return {
        "projects": projects,
        "project_id": pid,
        "task_types": task_types,
        "statuses": statuses,
        "persons": persons,
    }


def fetch_kitsu_shots_by_filter(settings, project_id="", task_type_id="", status_ids=None, person_id="", client=None):
    """Return sorted unique shot names matching the selected Kitsu project/task_type/artist/statuses."""
    cfg = _resolve_kitsu_config(settings)
    if client is None:
        client, cfg = _build_authenticated_client(settings)
    pid = str(project_id or cfg.get("kitsu_project_id") or "")
    if not pid:
        raise RuntimeError("No Kitsu project selected.")
    shots = client.get_shots(pid) or []
    tasks = client.get_project_tasks(pid) or []
    shot_map = {}
    for s in shots:
        sid = str(s.get("id") or "")
        sname = str(s.get("name") or "").strip()
        if sid and sname:
            shot_map[sid] = sname
    wanted_statuses = {str(x) for x in (status_ids or []) if x}
    wanted_tt = str(task_type_id or "").strip()
    wanted_person = str(person_id or "").strip()
    matched = set()
    for t in tasks:
        if wanted_tt and str(t.get("task_type_id") or "") != wanted_tt:
            continue
        if wanted_statuses and str(t.get("task_status_id") or "") not in wanted_statuses:
            continue
        if wanted_person and wanted_person not in _task_assignee_ids(t):
            continue
        eid = str(t.get("entity_id") or t.get("shot_id") or "")
        sname = shot_map.get(eid)
        if not sname and isinstance(t.get("entity"), dict):
            sname = str(t["entity"].get("name") or "").strip()
        if sname:
            matched.add(sname)
    return sorted(matched)


def update_kitsu_after_render(job, output_folder, settings, on_log=None):
    """Run in background thread after render finishes: update Kitsu task status & comment."""
    cfg = _resolve_kitsu_config(settings)
    if not cfg.get("kitsu_auto_update", True):
        return
    script_path = job.get("script") or ""
    writes = job.get("writes") or []
    output_path = writes[0].get("output") or "" if writes else ""

    task_name, status_name = detect_department_rule(script_path, output_path, cfg)
    if not task_name:
        return  # Neither *prep* nor *comp*

    url = cfg.get("kitsu_url", "")
    token = cfg.get("kitsu_token", "")
    project_id = cfg.get("kitsu_project_id", "")
    if not url or not token or not project_id:
        if on_log:
            on_log("Kitsu auto-update skipped (%s): configure Kitsu login/project in Settings or Data Kitsu Tools." % task_name, "warn")
        return

    info = extract_shot_info(output_path, script_path)
    shot_name = info["name"]
    comment_path = output_folder or info["output_dir"] or info["shot_dir"]

    def _run():
        try:
            client = KitsuRestClient(
                url=url,
                access_token=token,
                refresh_token=cfg.get("kitsu_refresh_token", ""),
                verify_ssl=bool(cfg.get("kitsu_verify_ssl", True)),
            )
            shots = client.get_shots(project_id)
            shot_id = None
            low_target = shot_name.lower()
            for s in shots:
                sname = str(s.get("name") or "").strip()
                if sname.lower() == low_target:
                    shot_id = str(s.get("id"))
                    break
            if not shot_id:
                # Fallback substring match (longest shot name first)
                matches = [s for s in shots if str(s.get("name") or "").strip().lower() in low_target]
                if matches:
                    best = max(matches, key=lambda x: len(str(x.get("name") or "")))
                    shot_id = str(best.get("id"))
            if not shot_id:
                if on_log:
                    on_log("Kitsu auto-update: shot '%s' not found in Kitsu project." % shot_name, "warn")
                return

            task_types = client.get_task_types(project_id)
            tt_by_id = {t["id"]: str(t.get("name") or "") for t in task_types if t.get("id")}
            tasks = client.get_shot_tasks(shot_id)
            target_task = next(
                (t for t in tasks if tt_by_id.get(t.get("task_type_id"), "").strip().lower() == task_name.lower()),
                None,
            )
            if not target_task:
                if on_log:
                    on_log("Kitsu auto-update: task '%s' not found on shot '%s'." % (task_name, shot_name), "warn")
                return

            statuses = client.get_task_statuses(project_id)
            st_obj = match_kitsu_status(statuses, status_name)
            if not st_obj:
                if on_log:
                    on_log("Kitsu auto-update: status '%s' not found in project." % status_name, "warn")
                return

            tid = str(target_task["id"])
            sid = str(st_obj["id"])
            dedup_key = (tid, _norm_comment_path(comment_path))
            with _POSTED_LOCK:
                already_local = dedup_key in _POSTED_COMMENTS
            if already_local and str(target_task.get("task_status_id") or "") == sid:
                if on_log:
                    on_log("Kitsu auto-update skipped: %s [%s] already commented (%s)" % (shot_name, task_name, comment_path), "ev")
                return

            try:
                existing_comments = client.get_task_comments(tid, limit=30)
            except Exception:
                existing_comments = []
            if str(target_task.get("task_status_id") or "") == sid and has_duplicate_comment(existing_comments, comment_path):
                with _POSTED_LOCK:
                    _POSTED_COMMENTS.add(dedup_key)
                if on_log:
                    on_log("Kitsu auto-update skipped: %s [%s] already commented (%s)" % (shot_name, task_name, comment_path), "ev")
                return

            res_comment = client.add_comment(tid, sid, comment_path)
            with _POSTED_LOCK:
                _POSTED_COMMENTS.add(dedup_key)
            if on_log:
                on_log("Kitsu updated: %s [%s -> %s] (%s)" % (shot_name, task_name, st_obj.get("name", status_name), comment_path), "ok")
            if cfg.get("auto_review_mp4", False) and output_path and isinstance(res_comment, dict) and res_comment.get("id"):
                try:
                    import trender_qc
                    mp4_out = os.path.join(info["output_dir"] or os.path.dirname(output_path), "%s_review.mp4" % shot_name)
                    ok_mp4, det = trender_qc.export_review_mp4(
                        output_path,
                        job.get("first", 1),
                        job.get("last", 1),
                        mp4_out,
                        fps=job.get("fps", 24.0),
                        burn_in={
                            "shot": shot_name,
                            "version": os.path.basename(script_path),
                            "color_space": cfg.get("color_space", "srgb"),
                        },
                    )
                    if ok_mp4 and cfg.get("kitsu_upload_preview", True):
                        client.upload_preview_file(str(res_comment["id"]), mp4_out)
                        if on_log:
                            on_log("Kitsu preview uploaded: %s" % os.path.basename(mp4_out), "ok")
                except Exception as mp4_exc:
                    if on_log:
                        on_log("Review MP4 skipped: %s" % mp4_exc, "warn")
        except Exception as exc:
            if on_log:
                on_log("Kitsu auto-update failed: %s" % exc, "warn")

    threading.Thread(target=_run, daemon=True).start()
