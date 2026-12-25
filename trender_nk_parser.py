# -*- coding: utf-8 -*-
"""Pure-Python Nuke (.nk / .nknc / .nkind) script parser and job builder for TRender+.

Parses Root metadata (frame range, fps, format, views) and Write-like nodes
(Write, Write2, DeepWrite, WriteGeo, WriteTank, SmartVector) including nested Groups
without requiring a running Nuke GUI session.
"""

import datetime
import json
import os
import re
import shutil
import trender_paths

try:
    from pathlib import Path
except ImportError:
    Path = trender_paths.Path

SUPPORTED_WRITE_CLASSES = (
    "Write",
    "Write2",
    "DeepWrite",
    "WriteGeo",
    "WriteTank",
    "SmartVector",
)

SCRIPT_EXTS = (".nk", ".nknc", ".nkind")
_NODE_HEADER_RE = re.compile(r"^\s*([A-Za-z_][A-Za-z0-9_]*)\s*\{\s*$")
_END_GROUP_RE = re.compile(r"^\s*end_group\s*$")
_INTERESTING_CLASSES = set(["Root", "Group"]) | set(SUPPORTED_WRITE_CLASSES)


def _strip_value(raw):
    val = raw.strip()
    if len(val) >= 2:
        if (val[0] == '"' and val[-1] == '"') or (val[0] == "{" and val[-1] == "}"):
            return val[1:-1]
    return val


def _parse_bool(raw):
    return _strip_value(raw).lower() in ("true", "1", "yes", "on")


def _parse_int(raw, default=0):
    try:
        return int(float(_strip_value(raw)))
    except Exception:
        return default


def _parse_float(raw, default=24.0):
    try:
        return float(_strip_value(raw))
    except Exception:
        return default


def _count_braces_outside_quotes(line):
    delta = 0
    in_quotes = False
    escaped = False
    for ch in line:
        if escaped:
            escaped = False
            continue
        if ch == "\\":
            escaped = True
            continue
        if ch == '"':
            in_quotes = not in_quotes
            continue
        if not in_quotes:
            if ch == "{":
                delta += 1
            elif ch == "}":
                delta -= 1
    return delta


def nuke_mode_for_script(script_path):
    ext = os.path.splitext(script_path or "")[1].lower()
    if ext == ".nknc":
        return "nc"
    if ext == ".nkind":
        return "indie"
    return ""


def _parse_format_wh(fmt_raw):
    """Extract (width, height, format_str) from a Nuke Root format knob string."""
    cleaned = _strip_value(fmt_raw)
    nums = re.findall(r"\b(\d+)\b", cleaned)
    if len(nums) >= 2:
        w, h = int(nums[0]), int(nums[1])
        return w, h, "%dx%d" % (w, h)
    return None, None, ""


def _movie_settings_from_knobs(knobs):
    codec = _strip_value(knobs.get("mov64_codec", ""))
    if not codec:
        return None
    code = codec.split("\t")[0].split()[0].strip() if codec else ""
    if not code:
        return None
    if code in ("AVdn",):
        profile = _strip_value(knobs.get("mov64_dnxhd_codec_profile", ""))
    elif code in ("avc1", "h264"):
        profile = _strip_value(knobs.get("mov_h264_codec_profile", ""))
    else:
        profile = _strip_value(knobs.get("mov_prores_codec_profile", ""))
    return {
        "codec": code,
        "profile": profile,
        "fps": _parse_float(knobs.get("mov64_fps", "24"), 24.0),
        "write_timecode": _parse_bool(knobs.get("mov64_write_timecode", "false")),
        "container": _strip_value(knobs.get("mov64_format", "")),
    }


def parse_nk_file(nk_path, include_disabled=False):
    """Parse a .nk/.nknc/.nkind script file and return Root metadata + Write nodes."""
    if not nk_path or not os.path.isfile(nk_path):
        raise IOError("Nuke script not found: %s" % nk_path)

    with open(nk_path, "rb") as fh:
        content = fh.read().decode("utf-8", errors="replace")

    root_meta = {
        "first": 1,
        "last": 100,
        "fps": 24.0,
        "views": ["main"],
        "w": None,
        "h": None,
        "format": "",
    }
    write_nodes = []

    group_stack = []
    node_stack = []

    def _finalize_node(node):
        node_class = node["class"]
        knobs = node["knobs"]
        if node_class == "Root":
            if "first_frame" in knobs:
                root_meta["first"] = _parse_int(knobs["first_frame"], 1)
            if "last_frame" in knobs:
                root_meta["last"] = _parse_int(knobs["last_frame"], 100)
            if "fps" in knobs:
                root_meta["fps"] = _parse_float(knobs["fps"], 24.0)
            if "format" in knobs:
                root_meta["w"], root_meta["h"], root_meta["format"] = _parse_format_wh(knobs["format"])
            if "views" in knobs:
                views_raw = _strip_value(knobs["views"])
                view_names = re.findall(r"\{([A-Za-z0-9_]+)", views_raw)
                if view_names:
                    root_meta["views"] = view_names
        elif node_class in SUPPORTED_WRITE_CLASSES:
            name = _strip_value(knobs.get("name", node_class))
            full_name = ".".join(group_stack + [name]) if group_stack else name
            file_path = _strip_value(knobs.get("file", "")).replace("\\", "/")
            disabled = _parse_bool(knobs.get("disable", "false"))
            use_limit = _parse_bool(knobs.get("use_limit", "false"))
            first_f = _parse_int(knobs.get("first", str(root_meta["first"])), root_meta["first"]) if use_limit else root_meta["first"]
            last_f = _parse_int(knobs.get("last", str(root_meta["last"])), root_meta["last"]) if use_limit else root_meta["last"]
            file_type = _strip_value(knobs.get("file_type", ""))
            if not file_type and file_path:
                file_type = os.path.splitext(file_path)[1].lower().lstrip(".")

            if include_disabled or not disabled:
                write_nodes.append({
                    "name": full_name,
                    "short_name": name,
                    "class": node_class,
                    "output": file_path,
                    "file": file_path,
                    "disabled": disabled,
                    "use_limit": use_limit,
                    "limit": [first_f, last_f] if use_limit else None,
                    "first": first_f,
                    "last": last_f,
                    "file_type": file_type,
                    "datatype": _strip_value(knobs.get("datatype", "")),
                    "compression": _strip_value(knobs.get("compression", "")),
                    "channels": _strip_value(knobs.get("channels", "")),
                    "colorspace": _strip_value(knobs.get("colorspace", "") or knobs.get("ocioColorspace", "")),
                    "views": list(root_meta["views"]),
                    "width": root_meta["w"],
                    "height": root_meta["h"],
                    "movie": _movie_settings_from_knobs(knobs),
                })

    for raw_line in content.splitlines():
        stripped = raw_line.strip()
        if not stripped or stripped.startswith("#"):
            continue

        if _END_GROUP_RE.match(raw_line):
            while node_stack:
                top = node_stack.pop()
                if top["class"] == "Group":
                    break
                _finalize_node(top)
            if group_stack:
                group_stack.pop()
            continue

        m_hdr = _NODE_HEADER_RE.match(raw_line)
        if m_hdr:
            node_class = m_hdr.group(1)
            if node_stack and node_stack[-1]["class"] == "Group" and not node_stack[-1].get("pushed"):
                grp_name = _strip_value(node_stack[-1]["knobs"].get("name", "Group"))
                group_stack.append(grp_name)
                node_stack[-1]["pushed"] = True
            node_stack.append({"class": node_class, "knobs": {}, "depth": 1})
            continue

        if not node_stack:
            continue

        cur = node_stack[-1]
        if "{" not in raw_line and "}" not in raw_line:
            delta = 0
        elif '"' not in raw_line:
            delta = raw_line.count("{") - raw_line.count("}")
        else:
            delta = _count_braces_outside_quotes(raw_line)
        cur["depth"] += delta
        if cur["depth"] <= 0:
            node_stack.pop()
            if cur["class"] == "Group":
                if cur.get("pushed") and group_stack:
                    group_stack.pop()
            else:
                _finalize_node(cur)
            continue

        if cur["depth"] == 1 and cur["class"] in _INTERESTING_CLASSES:
            parts = stripped.split(None, 1)
            if len(parts) == 2:
                cur["knobs"][parts[0]] = parts[1]

    write_nodes.sort(key=lambda item: item["name"].lower())
    return {
        "script_path": os.path.abspath(nk_path).replace("\\", "/"),
        "first_frame": root_meta["first"],
        "last_frame": root_meta["last"],
        "fps": root_meta["fps"],
        "format": root_meta["format"],
        "width": root_meta["w"],
        "height": root_meta["h"],
        "views": root_meta["views"],
        "write_nodes": write_nodes,
    }


def _session_env(pass_env_prefixes=()):
    env = {key: os.environ.get(key, "") for key in ("NUKE_PATH", "PYTHONPATH", "OCIO")}
    prefixes = tuple(str(p).strip().upper() for p in (pass_env_prefixes or ()) if str(p).strip())
    for key, value in os.environ.items():
        name = key.upper()
        if prefixes and name.startswith(prefixes) and not any(w in name for w in ("KEY", "TOKEN", "SECRET", "PASSWORD")):
            env[key] = value
    return env


def build_job_from_write(
    script_path,
    write_info,
    first_frame,
    last_frame,
    fps=24.0,
    format_text="",
    nuke_exe="",
    renders_dir=None,
    extra_options=None,
    snapshot_source=None,
    pass_env_prefixes=(),
):
    """Create a TRender+ job folder, snapshot copy, and job.json for one Write node."""
    renders_root = Path(renders_dir) if renders_dir else trender_paths.log_dir()
    renders_root.mkdir(parents=True, exist_ok=True)

    abs_script = os.path.abspath(script_path).replace("\\", "/")
    src_to_copy = snapshot_source if (snapshot_source and os.path.isfile(snapshot_source)) else abs_script
    stamp = datetime.datetime.now().strftime("%Y%m%d_%H%M%S_%f")[:19]
    write_name = write_info.get("name") or write_info.get("full_name") or "Write1"
    label = re.sub(r"[^A-Za-z0-9_.-]+", "_", "%s_%s" % (Path(abs_script).stem, write_name))
    folder = renders_root / ("%s_%s" % (stamp, label))
    folder.mkdir(parents=True, exist_ok=True)

    snapshot = folder / ("snapshot_" + Path(abs_script).name)
    if os.path.isfile(src_to_copy):
        shutil.copy2(src_to_copy, snapshot)

    exe = nuke_exe or trender_paths.get_default_nuke_executable()
    w_entry = {
        "name": write_name,
        "output": write_info.get("output") or write_info.get("file") or "",
        "file_type": write_info.get("file_type", ""),
        "datatype": write_info.get("datatype", ""),
        "compression": write_info.get("compression", ""),
        "channels": write_info.get("channels", ""),
        "colorspace": write_info.get("colorspace", ""),
        "views": write_info.get("views") or ["main"],
        "limit": write_info.get("limit"),
        "width": write_info.get("width"),
        "height": write_info.get("height"),
        "movie": write_info.get("movie"),
    }

    job = {
        "version": 1,
        "script": abs_script,
        "snapshot": str(snapshot).replace("\\", "/"),
        "writes": [w_entry],
        "first": int(first_frame),
        "last": int(last_frame),
        "nuke_exe": exe,
        "nuke_mode": nuke_mode_for_script(abs_script),
        "nuke_version": "",
        "fps": float(fps or 24.0),
        "format": format_text or "",
        "width": w_entry.get("width"),
        "height": w_entry.get("height"),
        "env": _session_env(pass_env_prefixes),
        "created": datetime.datetime.now().isoformat(timespec="seconds"),
    }
    if extra_options:
        job.update(extra_options)

    job_path = folder / "job.json"
    job_path.write_text(json.dumps(job, indent=2), encoding="utf-8")
    return job_path
