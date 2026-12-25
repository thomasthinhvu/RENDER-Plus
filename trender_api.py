# -*- coding: utf-8 -*-
"""Programmatic API, Render Presets, Batch Exporter, and Callback Hooks for TRender+."""

import copy
import json
import os
import sys
from pathlib import Path

import trender_nk_parser
import trender_paths

_BEFORE_SUBMIT_HOOKS = []
_AFTER_SUBMIT_HOOKS = []
_JOB_FINISHED_HOOKS = []

DEFAULT_PRESETS = {
    "Default": {
        "use_nukex": False,
        "proxy_mode": False,
        "use_gpu": True,
        "gpu_index": 0,
        "use_local_file_cache": True,
        "auto_update_localization": False,
        "frame_step": 1,
        "slate": True,
        "fresh_after_chunk": "short",
    },
    "Fast Draft (Proxy + Step 2)": {
        "use_nukex": False,
        "proxy_mode": True,
        "use_gpu": True,
        "gpu_index": 0,
        "use_local_file_cache": True,
        "auto_update_localization": False,
        "frame_step": 2,
        "slate": False,
        "fresh_after_chunk": "short",
    },
    "Heavy Comp (NukeX + Local Cache)": {
        "use_nukex": True,
        "proxy_mode": False,
        "use_gpu": True,
        "gpu_index": 0,
        "use_local_file_cache": True,
        "auto_update_localization": True,
        "frame_step": 1,
        "slate": True,
        "fresh_after_chunk": "short",
    },
}


# ----------------------------------------------------------------------
# Callback Hooks
# ----------------------------------------------------------------------
def register_before_submit(func):
    if callable(func) and func not in _BEFORE_SUBMIT_HOOKS:
        _BEFORE_SUBMIT_HOOKS.append(func)


def register_after_submit(func):
    if callable(func) and func not in _AFTER_SUBMIT_HOOKS:
        _AFTER_SUBMIT_HOOKS.append(func)


def register_on_job_finished(func):
    if callable(func) and func not in _JOB_FINISHED_HOOKS:
        _JOB_FINISHED_HOOKS.append(func)


def clear_callbacks():
    del _BEFORE_SUBMIT_HOOKS[:]
    del _AFTER_SUBMIT_HOOKS[:]
    del _JOB_FINISHED_HOOKS[:]


def run_before_submit(job_config):
    for func in list(_BEFORE_SUBMIT_HOOKS):
        func(job_config)


def run_after_submit(job_dict):
    for func in list(_AFTER_SUBMIT_HOOKS):
        try:
            func(job_dict)
        except Exception as exc:
            print("TRender+ after_submit hook error:", exc)


def run_on_job_finished(job_dict):
    for func in list(_JOB_FINISHED_HOOKS):
        try:
            func(job_dict)
        except Exception as exc:
            print("TRender+ job_finished hook error:", exc)


# ----------------------------------------------------------------------
# Render Presets
# ----------------------------------------------------------------------
def presets_file():
    return trender_paths.settings_dir() / "presets.json"


def load_presets():
    pfile = presets_file()
    if pfile.is_file():
        try:
            data = json.loads(pfile.read_text(encoding="utf-8"))
            if isinstance(data, dict) and data:
                return data
        except Exception:
            pass
    data = copy.deepcopy(DEFAULT_PRESETS)
    try:
        pfile.parent.mkdir(parents=True, exist_ok=True)
        pfile.write_text(json.dumps(data, indent=2), encoding="utf-8")
    except OSError:
        pass
    return data


def save_preset(name, preset_data):
    presets = load_presets()
    presets[name] = copy.deepcopy(preset_data)
    pfile = presets_file()
    pfile.parent.mkdir(parents=True, exist_ok=True)
    tmp = pfile.with_suffix(".tmp")
    tmp.write_text(json.dumps(presets, indent=2), encoding="utf-8")
    os.replace(tmp, pfile)
    return presets


def delete_preset(name):
    presets = load_presets()
    if name in presets:
        del presets[name]
        pfile = presets_file()
        pfile.parent.mkdir(parents=True, exist_ok=True)
        tmp = pfile.with_suffix(".tmp")
        tmp.write_text(json.dumps(presets, indent=2), encoding="utf-8")
        os.replace(tmp, pfile)
    return presets


# ----------------------------------------------------------------------
# Batch Script & CLI Export
# ----------------------------------------------------------------------
def build_cli_command_string(job, threads=4, cache_gb=8):
    exe = job.get("nuke_exe") or trender_paths.get_default_nuke_executable() or "Nuke"
    parts = ['"%s"' % exe]
    mode = {"nc": "--nc", "indie": "--indie"}.get(job.get("nuke_mode") or "", "")
    if mode:
        parts.append(mode)
    if job.get("use_nukex"):
        parts.append("--nukex")
    if job.get("use_gpu", True):
        parts.extend(["--gpu", str(int(job.get("gpu_index", 0)))])
    if job.get("use_local_file_cache", True):
        parts.append("--use-local-file-cache")
    parts.append("-p" if job.get("proxy_mode") else "-f")
    writes = ",".join(w["name"] for w in job.get("writes", [])) or "Write1"
    step = max(1, int(job.get("frame_step", 1)))
    parts.extend([
        "-i",
        "-m", str(max(1, int(threads))),
        "-c", "%dG" % max(1, int(cache_gb)),
        "-X", writes,
        "-F", "%d-%dx%d" % (int(job["first"]), int(job["last"]), step),
        '"%s"' % (job.get("snapshot") or job.get("script") or ""),
    ])
    return " ".join(parts)


def export_batch_script(jobs_list, output_path, slices=2, threads=4, cache_gb=8):
    """Export one or more jobs to a standalone .bat (Windows) or .sh (macOS/Linux) file."""
    output_path = str(output_path)
    is_bat = output_path.lower().endswith(".bat") or (sys.platform == "win32" and not output_path.lower().endswith(".sh"))
    lines = []
    if is_bat:
        lines.extend(["@echo off", "title TRENDER_PLUS_BATCH", "echo Starting TRender+ Batch..."])
    else:
        lines.extend(["#!/usr/bin/env bash", "set -e", 'echo "Starting TRender+ Batch..."'])

    for job in jobs_list:
        exe = job.get("nuke_exe") or trender_paths.get_default_nuke_executable() or "Nuke"
        writes = ",".join(w["name"] for w in job.get("writes", [])) or "Write1"
        f1, f2 = int(job["first"]), int(job["last"])
        step = max(1, int(job.get("frame_step", 1)))
        script = job.get("snapshot") or job.get("script") or ""
        flags = []
        mode = {"nc": "--nc", "indie": "--indie"}.get(job.get("nuke_mode") or "", "")
        if mode:
            flags.append(mode)
        if job.get("use_nukex"):
            flags.append("--nukex")
        if job.get("use_gpu", True):
            flags.append("--gpu %d" % int(job.get("gpu_index", 0)))
        if job.get("use_local_file_cache", True):
            flags.append("--use-local-file-cache")
        flags.append("-p" if job.get("proxy_mode") else "-f")
        flag_str = " ".join(flags)

        n_slices = max(1, int(slices))
        span = max(1, f2 - f1 + 1)
        slice_span = max(1, span // n_slices)

        lines.append(('echo [STARTING] %s' if is_bat else 'echo "[STARTING] %s"') % writes)
        for idx in range(n_slices):
            sf1 = f1 + idx * slice_span
            sf2 = (f1 + (idx + 1) * slice_span - 1) if idx < n_slices - 1 else f2
            if sf1 > f2:
                break
            cmd = '"%s" %s -i -m %d -c %dG -X %s -F %d-%dx%d "%s"' % (
                exe, flag_str, max(1, int(threads)), max(1, int(cache_gb)), writes, sf1, sf2, step, script
            )
            if is_bat:
                lines.append(('start /b /low "Slice_%d" %s' % (idx + 1, cmd)) if n_slices > 1 else cmd)
            else:
                lines.append(("nice -n 10 %s &" % cmd) if n_slices > 1 else ("nice -n 10 %s" % cmd))
        if not is_bat and n_slices > 1:
            lines.append("wait")
        lines.append(('echo [DONE] %s' if is_bat else 'echo "[DONE] %s"') % writes)

    content = ("\r\n" if is_bat else "\n").join(lines) + ("\r\n" if is_bat else "\n")
    with open(output_path, "wb") as fh:
        fh.write(content.encode("utf-8"))
    if not is_bat:
        try:
            os.chmod(output_path, 0o755)
        except OSError:
            pass
    return output_path


# ----------------------------------------------------------------------
# Programmatic Job Creation
# ----------------------------------------------------------------------
def create_job_for_script(script_path, write_name=None, first_frame=None, last_frame=None, **options):
    parsed = trender_nk_parser.parse_nk_file(script_path, include_disabled=False)
    writes = parsed["write_nodes"]
    if not writes:
        raise ValueError("No enabled Write nodes found in %s" % script_path)
    selected = [w for w in writes if w["name"] == write_name] if write_name else [writes[0]]
    if not selected:
        raise ValueError("Write node %r not found in %s" % (write_name, script_path))
    w = selected[0]
    f1 = first_frame if first_frame is not None else w["first"]
    f2 = last_frame if last_frame is not None else w["last"]
    cfg = {"script": script_path, "write": w, "first": f1, "last": f2, "options": options}
    run_before_submit(cfg)
    job_path = trender_nk_parser.build_job_from_write(
        script_path=script_path,
        write_info=w,
        first_frame=cfg["first"],
        last_frame=cfg["last"],
        fps=parsed["fps"],
        format_text=parsed["format"],
        extra_options=cfg["options"],
    )
    run_after_submit({"job_path": str(job_path), "script": script_path, "write": w["name"]})
    return str(job_path)
