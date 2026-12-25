# -*- coding: utf-8 -*-
"""Pre-Flight Script Validator for TRender+.

Scans a Nuke script (.nk / .nknc / .nkind) before spawning Nuke workers to catch:
- Missing or offline Read / DeepRead / ReadGeo media files
- Low free disk space on Write output drive (< threshold GB)
- Heavy temporal/GPU nodes (NeatVideo, Kronos, OFlow, CopyCat, ZDefocus, etc.)
"""

from concurrent.futures import ThreadPoolExecutor
import os
import re
import shutil

_HEAVY_NODE_PATTERNS = (
    ("NeatVideo", re.compile(r"OFXcom\.absoft\.neatvideo|NeatVideo", re.IGNORECASE)),
    ("Kronos", re.compile(r"\bKronos\b", re.IGNORECASE)),
    ("OFlow", re.compile(r"\bOFlow2?\b", re.IGNORECASE)),
    ("CopyCat", re.compile(r"\bCopyCat\b", re.IGNORECASE)),
    ("Inference", re.compile(r"\bInference\b", re.IGNORECASE)),
    ("ZDefocus", re.compile(r"\bZDefocus2?\b", re.IGNORECASE)),
    ("VectorBlur", re.compile(r"\bVectorBlur2?\b", re.IGNORECASE)),
    ("MotionBlur", re.compile(r"\bMotionBlur\b", re.IGNORECASE)),
)


def _expand_frame(pattern, frame):
    p = str(pattern or "").strip()
    m_pct = re.search(r"%0?(\d*)d", p)
    if m_pct:
        pad = int(m_pct.group(1) or 1)
        return p[:m_pct.start()] + ("%0*d" % (pad, int(frame))) + p[m_pct.end():]
    m_hash = re.search(r"(#+)", p)
    if m_hash:
        pad = len(m_hash.group(1))
        return p[:m_hash.start()] + ("%0*d" % (pad, int(frame))) + p[m_hash.end():]
    return p


def _existing_drive_root(path):
    cur = os.path.abspath(path)
    while cur and not os.path.exists(cur):
        parent = os.path.dirname(cur)
        if parent == cur:
            break
        cur = parent
    return cur


_SHOT_CODE_RE = re.compile(r"([A-Za-z0-9]+_[A-Za-z0-9]+_\d+[A-Za-z0-9]*)", re.I)
_SEQ_CODE_RE = re.compile(r"(?:^|[_\-/\\])(SC\d+[A-Za-z0-9]*|SQ\d+[A-Za-z0-9]*|EP\d+[A-Za-z0-9]*)(?=[_\-/\\.]|$)", re.I)
_VER_TOKEN_RE = re.compile(r"(?:^|[_\-.])v(\d{1,4})(?=[_\-.\/\\]|$)", re.I)


def extract_shot_and_version(path):
    """Extract canonical shot code, sequence token, and version number from a .nk or output path."""
    norm = str(path or "").strip().replace("\\", "/")
    if not norm:
        return {"shot": "", "seq": "", "ver_num": 0, "ver_label": "", "ver_pad": 2}
    stem = os.path.splitext(os.path.basename(norm))[0]
    parent_dir = os.path.basename(os.path.dirname(norm))
    shot = ""
    for candidate in (stem, parent_dir, norm):
        m = _SHOT_CODE_RE.search(candidate)
        if m:
            shot = m.group(1)
            break
    seq = ""
    for candidate in (shot, norm):
        m_sq = _SEQ_CODE_RE.search(candidate)
        if m_sq:
            seq = m_sq.group(1)
            break
    ver_num = 0
    ver_label = ""
    ver_pad = 2
    for candidate in (stem, parent_dir, norm):
        ms = list(_VER_TOKEN_RE.finditer(candidate))
        if ms:
            raw_digits = ms[-1].group(1)
            ver_num = int(raw_digits)
            ver_pad = max(2, len(raw_digits))
            ver_label = "v%0*d" % (ver_pad, ver_num)
            break
    return {
        "shot": shot,
        "seq": seq,
        "ver_num": ver_num,
        "ver_label": ver_label,
        "ver_pad": ver_pad,
    }


def suggest_fixed_output_path(output_path, script_info, out_info):
    """Suggest corrected Write output path matching script_info's shot code, sequence, and version."""
    fixed = str(output_path or "").strip().replace("\\", "/")
    if not fixed:
        return fixed
    s_shot = script_info.get("shot") or ""
    o_shot = out_info.get("shot") or ""
    if s_shot and o_shot and s_shot.lower() != o_shot.lower():
        fixed = re.sub(re.escape(o_shot), s_shot, fixed, flags=re.I)
    s_seq = script_info.get("seq") or ""
    o_seq = out_info.get("seq") or ""
    if s_seq and o_seq and s_seq.lower() != o_seq.lower():
        fixed = re.sub(
            r"(?i)(?<=[_\-/\\])" + re.escape(o_seq) + r"(?=[_\-/\\.]|$)",
            s_seq,
            fixed,
        )
    s_ver = int(script_info.get("ver_num") or 0)
    o_ver = int(out_info.get("ver_num") or 0)
    if s_ver > 0 and o_ver > 0 and s_ver != o_ver:
        def _repl_ver(m):
            digits = m.group(1)
            if int(digits) != o_ver:
                return m.group(0)
            pad = max(2, len(digits))
            prefix = m.group(0)[:-len(digits) - 1]  # separator + before 'v'
            vchar = m.group(0)[len(prefix)]  # preserve 'v' or 'V'
            return "%s%s%0*d" % (prefix, vchar, pad, s_ver)
        fixed = _VER_TOKEN_RE.sub(_repl_ver, fixed)
    return fixed


def check_output_mismatches(script_path, writes_or_outputs):
    """Compare original .nk shot/version against each Write node's output path."""
    s_info = extract_shot_and_version(script_path)
    if not s_info.get("shot") and not s_info.get("ver_num"):
        return []
    items = []
    for entry in (writes_or_outputs or []):
        if isinstance(entry, dict):
            w_name = entry.get("name") or entry.get("full_name") or "Write"
            out_path = entry.get("output") or entry.get("file") or ""
        elif isinstance(entry, (tuple, list)) and len(entry) >= 2:
            w_name, out_path = str(entry[0] or "Write"), str(entry[1] or "")
        else:
            w_name, out_path = "Write", str(entry or "")
        out_path = out_path.strip()
        if not out_path:
            continue
        o_info = extract_shot_and_version(out_path)
        s_shot = s_info.get("shot") or ""
        o_shot = o_info.get("shot") or ""
        s_ver = int(s_info.get("ver_num") or 0)
        o_ver = int(o_info.get("ver_num") or 0)

        shot_mismatch = bool(s_shot and o_shot and s_shot.lower() != o_shot.lower())
        ver_mismatch = bool(s_ver > 0 and o_ver > 0 and s_ver != o_ver)
        if not shot_mismatch and not ver_mismatch:
            continue

        suggested = suggest_fixed_output_path(out_path, s_info, o_info)
        if shot_mismatch:
            kind = "shot_mismatch"
            msg = "Write '%s' points to shot '%s' instead of '%s' (%s)" % (w_name, o_shot, s_shot, out_path)
        else:
            kind = "version_mismatch"
            msg = "Write '%s' points to '%s' instead of '%s' (%s)" % (
                w_name, o_info.get("ver_label"), s_info.get("ver_label"), out_path
            )
        items.append({
            "kind": kind,
            "write_name": w_name,
            "script_path": str(script_path or "").replace("\\", "/"),
            "script_shot": s_shot,
            "script_ver": s_info.get("ver_label") or "",
            "output_path": out_path.replace("\\", "/"),
            "output_shot": o_shot,
            "output_ver": o_info.get("ver_label") or "",
            "suggested_path": suggested,
            "message": msg,
        })
    return items


def patch_write_file_in_nk(nk_path, old_output, new_output, write_name="", make_backup=True):
    """Update exact Write output path string inside a .nk file safely, optionally saving .autofix_bak."""
    if not nk_path or not os.path.isfile(nk_path) or not old_output or not new_output:
        return False, ""
    if old_output.replace("\\", "/") == new_output.replace("\\", "/"):
        return False, ""
    with open(nk_path, "rb") as fh:
        raw = fh.read().decode("utf-8", errors="replace")
    old_fwd = old_output.replace("\\", "/")
    old_bck = old_output.replace("/", "\\")
    new_fwd = new_output.replace("\\", "/")
    if old_fwd not in raw and old_bck not in raw:
        return False, ""
    backup_path = ""
    if make_backup:
        backup_path = nk_path + ".autofix_bak"
        try:
            if not os.path.isfile(backup_path):
                shutil.copy2(nk_path, backup_path)
        except Exception:
            pass
    updated = raw.replace(old_fwd, new_fwd).replace(old_bck, new_fwd)
    with open(nk_path, "wb") as fh:
        fh.write(updated.encode("utf-8"))
    return True, backup_path


def validate_nk_script(script_path, first_frame=1, last_frame=1, output_paths=None, min_free_gb=10.0, original_script=""):
    """Return dict(ok, errors, warnings, heavy_nodes, missing_reads, mismatches, free_gb)."""
    errors = []
    warnings = []
    heavy_nodes = []
    missing_reads = []
    free_gb = None

    mismatches = check_output_mismatches(original_script or script_path, output_paths)
    for mm in mismatches:
        errors.append(mm["message"])

    if not script_path or not os.path.isfile(script_path):
        return {
            "ok": False,
            "errors": ["Script file not found: %s" % script_path],
            "warnings": [],
            "heavy_nodes": [],
            "missing_reads": [],
            "free_gb": None,
        }

    try:
        with open(script_path, "rb") as fh:
            txt = fh.read().decode("utf-8", errors="replace")
    except Exception as exc:
        return {
            "ok": False,
            "errors": ["Could not read script: %s" % exc],
            "warnings": [],
            "heavy_nodes": [],
            "missing_reads": [],
            "free_gb": None,
        }

    for label, rx in _HEAVY_NODE_PATTERNS:
        if rx.search(txt):
            heavy_nodes.append(label)
    if heavy_nodes:
        warnings.append(
            "Heavy GPU/Temporal nodes detected (%s) — Smart Hardware Plan recommended."
            % ", ".join(heavy_nodes)
        )

    # Check Read / DeepRead / ReadGeo file knobs concurrently (fast on SMB/NAS)
    read_blocks = re.findall(r"^(?:Read|DeepRead|ReadGeo2?)\s*\{([^}]*)\}", txt, re.M)
    read_probes = []
    for blk in read_blocks:
        if re.search(r"^\s*disable\s+true\b", blk, re.M):
            continue
        m_file = re.search(r'^\s*file\s+"?([^\r\n"]+)', blk, re.M)
        if not m_file:
            continue
        raw = m_file.group(1).strip().strip('"')
        if not raw or raw.startswith("["):
            continue

        m_rf = re.search(r"^\s*first\s+(\d+)", blk, re.M)
        m_rl = re.search(r"^\s*last\s+(\d+)", blk, re.M)
        rf = int(m_rf.group(1)) if m_rf else int(first_frame)
        rl = int(m_rl.group(1)) if m_rl else int(last_frame)
        is_seq = _expand_frame(raw, rf) != raw
        samples = sorted(set([rf, (rf + rl) // 2, rl] if is_seq else [rf]))
        read_probes.append((raw, samples))

    if read_probes:
        unique_paths = list({_expand_frame(raw, fr) for raw, smps in read_probes for fr in smps})
        exists_map = {}
        if unique_paths:
            with ThreadPoolExecutor(max_workers=min(16, max(1, len(unique_paths)))) as pool:
                for p_str, ok_f in zip(unique_paths, pool.map(os.path.isfile, unique_paths)):
                    exists_map[p_str] = ok_f
        for raw, smps in read_probes:
            missing_for_node = [fr for fr in smps if not exists_map.get(_expand_frame(raw, fr), False)]
            if missing_for_node:
                missing_reads.append({"file": raw, "missing_sample_frames": missing_for_node})

    if missing_reads:
        sample_desc = "; ".join(
            "%s (frames %s)" % (os.path.basename(m["file"]), ",".join(str(x) for x in m["missing_sample_frames"]))
            for m in missing_reads[:3]
        )
        if len(missing_reads) > 3:
            sample_desc += " (+%d more)" % (len(missing_reads) - 3)
        errors.append("Missing Read media: %s" % sample_desc)

    # Check output disk free space
    for out in (output_paths or []):
        out_str = str(out[1] if isinstance(out, (tuple, list)) and len(out) >= 2 else out)
        if not out_str:
            continue
        probe = _existing_drive_root(os.path.dirname(out_str))
        if probe and os.path.exists(probe):
            try:
                usage = shutil.disk_usage(probe)
                gb = usage.free / (1024.0 ** 3)
                free_gb = gb if free_gb is None else min(free_gb, gb)
                if gb < float(min_free_gb):
                    warnings.append("Low disk space on %s: %.1f GB free (< %.0f GB)" % (probe, gb, min_free_gb))
            except Exception:
                pass

    return {
        "ok": len(errors) == 0,
        "errors": errors,
        "warnings": warnings,
        "heavy_nodes": heavy_nodes,
        "missing_reads": missing_reads,
        "mismatches": mismatches,
        "free_gb": free_gb,
    }
