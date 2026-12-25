# -*- coding: utf-8 -*-
"""High-speed multi-threaded .nk shot scanner with strict shot naming filter, CSV index cache,
and incremental quick-refresh for new versions."""

from concurrent.futures import ThreadPoolExecutor, as_completed
import csv
import hashlib
import json
import os
import re
import threading
import time
from pathlib import Path

import trender_kitsu
import trender_nk_parser
import trender_paths

NK_EXTS = (".nk", ".nknc", ".nkind")
VERSION_RE = re.compile(r"(?:^|[_\-.])v(\d{1,4})(?=[_\-.]|$)", re.I)
_CANONICAL_SHOT_RE = re.compile(r"^([A-Za-z0-9]+_[A-Za-z0-9]+_\d+[A-Za-z0-9]*)(?:[_-]|$)", re.I)

# Reject autosaves, backups, temp tilde prefixes/suffixes, and TRender+ internal snapshots
BANNED_NAME_RE = re.compile(
    r"(?:autosave|bckp|backup|(?:^|[_\-.])bak(?:$|[_\-.])|~|\.(?:tmp|bak|autosave))",
    re.I,
)
# Strict studio shot naming pattern: e.g. HHCC_SC14_0210_Tom-comp_v01.nk
STRICT_SHOT_NK_RE = re.compile(
    r"^[A-Za-z0-9]+_[A-Za-z0-9]+_[A-Za-z0-9-]+(?:_[A-Za-z0-9-]+)*_v\d{1,4}\.nk$",
    re.I,
)

# Prune non-script media/render/backup folders early during directory walk (massive NAS speedup)
SKIP_DIR_NAMES = {
    "_old", "old", "archive", "_archive", "backup", "backups", "bckp", "bak",
    "autosave", ".git", "__pycache__", "renders", "render", "plates", "plate",
    "precomp", "precomps", "exr", "mov", "mp4", "playblast", "playblasts",
    "export", "exports", "publish", "published", "footage", "textures", "texture",
    "cache", "caches", "sim", "geo", "abc", "usd", "alembic", "proxy", "proxies",
    "dailies", "review", "from vfx", "from da", "to client", "04_resources", "resources",
}

CSV_COLUMNS = (
    "script_path",
    "script_dir",
    "shot_name",
    "department",
    "version",
    "version_label",
    "mtime",
    "size",
    "fps",
    "format",
    "first_frame",
    "last_frame",
    "selected_write_idx",
    "parsed",
    "write_nodes_json",
    "disk_status_json",
)


def should_skip_nk(path, root_dir=None, strict=True):
    """Filter out autosaves, bak/bckp/tilde files, non-shot scripts (if strict=True), and pruned dirs."""
    norm = str(path or "").replace("\\", "/")
    bn = os.path.basename(norm)
    low_bn = bn.lower()
    if (
        not bn
        or bn.startswith(".")
        or bn.startswith("~")
        or bn.endswith("~")
        or low_bn.startswith("snapshot_")
        or BANNED_NAME_RE.search(bn)
    ):
        return True
    if strict:
        if not STRICT_SHOT_NK_RE.match(bn):
            return True
    else:
        if not low_bn.endswith(NK_EXTS):
            return True

    if root_dir:
        try:
            rel = os.path.relpath(norm, str(root_dir)).replace("\\", "/").lower()
            parts = [p for p in rel.split("/") if p and p != ".."]
        except ValueError:
            parts = [p for p in norm.lower().split("/") if p]
        for seg in parts[:-1]:
            if seg in SKIP_DIR_NAMES or seg.startswith("."):
                return True
    else:
        parts = [p for p in norm.lower().split("/") if p]
        for seg in parts[:-1]:
            if seg in SKIP_DIR_NAMES:
                return True
    return False


def parse_script_identity(nk_path):
    """Extract shot_name, department, integer version, and grouping key from a .nk path."""
    norm = os.path.abspath(str(nk_path)).replace("\\", "/")
    p = Path(norm)
    stem = p.stem
    ver_matches = list(VERSION_RE.finditer(stem))
    if ver_matches:
        ver_num = int(ver_matches[-1].group(1))
        ver_label = "v%02d" % ver_num
        base_stem = (stem[:ver_matches[-1].start()] + stem[ver_matches[-1].end():]).strip("_-.")
    else:
        ver_num = 0
        ver_label = "-"
        base_stem = stem

    low_full = norm.lower()
    low_stem = stem.lower()
    if "prep" in low_stem or "/prep/" in low_full:
        dept = "prep"
    elif "comp" in low_stem or "/comp/" in low_full or "/cmp/" in low_full:
        dept = "comp"
    else:
        dept = "other"

    info = trender_kitsu.extract_shot_info(script_path=norm)
    shot_name = (info.get("name") or "").strip()
    generic_dirs = {"scenefiles", "scenefile", "comp", "cmp", "prep", "roto", "nuke", "nk", "work", "wip"}
    low_base = base_stem.lower()
    m_canon = _CANONICAL_SHOT_RE.match(base_stem)
    if m_canon:
        shot_name = m_canon.group(1)
    else:
        best_parent_shot = ""
        for anc in list(p.parents)[:5]:
            aname = anc.name.strip()
            if not aname or aname.lower() in generic_dirs:
                continue
            if low_base == aname.lower() or low_base.startswith(aname.lower() + "_") or low_base.startswith(aname.lower() + "-"):
                best_parent_shot = aname
                break
        if best_parent_shot:
            shot_name = best_parent_shot
        elif not shot_name or shot_name.lower() in generic_dirs:
            shot_name = re.sub(r"[_\-.](?:[A-Za-z0-9]+-)?(comp|cmp|prep|roto)$", "", base_stem, flags=re.I).strip("_-.") or base_stem or stem

    task_tag = ""
    if shot_name and base_stem.lower().startswith(shot_name.lower()):
        task_tag = base_stem[len(shot_name):].strip("_-.")
    if not task_tag:
        task_tag = dept

    # Group strictly 1 row per shot regardless of version or artist/dept tag
    group_key = shot_name.lower()
    return {
        "shot_name": shot_name,
        "department": dept,
        "task_tag": task_tag,
        "version": ver_num,
        "version_label": ver_label,
        "base_stem": base_stem or stem,
        "group_key": group_key,
    }


def _scan_dir_cached(out_dir, dir_cache, cache_lock=None):
    """Return {filename: (size, mtime)} for out_dir using thread-safe dir_cache."""
    key = os.path.normcase(os.path.abspath(out_dir)) if out_dir else ""
    if not key:
        return {}
    if dir_cache is not None:
        if cache_lock:
            with cache_lock:
                if key in dir_cache:
                    return dir_cache[key]
        elif key in dir_cache:
            return dir_cache[key]
    listing = {}
    try:
        with os.scandir(out_dir) as it:
            for entry in it:
                try:
                    if entry.is_file():
                        st = entry.stat()
                        listing[entry.name] = (st.st_size, st.st_mtime)
                except OSError:
                    pass
    except OSError:
        listing = {}
    if dir_cache is not None:
        if cache_lock:
            with cache_lock:
                dir_cache[key] = listing
        else:
            dir_cache[key] = listing
    return listing


def _expand_seq_name(pat_bn, frame_num):
    m = re.search(r"%0?(\d+)d", pat_bn)
    if m:
        return pat_bn[:m.start()] + ("%0*d" % (int(m.group(1)), int(frame_num))) + pat_bn[m.end():]
    if "%d" in pat_bn:
        return pat_bn.replace("%d", str(int(frame_num)))
    m_hash = re.search(r"(#+)", pat_bn)
    if m_hash:
        return pat_bn[:m_hash.start()] + ("%0*d" % (len(m_hash.group(1)), int(frame_num))) + pat_bn[m_hash.end():]
    return pat_bn


def check_write_disk_status(write_info, first_frame, last_frame, nk_mtime, dir_cache=None, cache_lock=None):
    """Check how many expected output frames exist on disk and whether .nk is newer than rendered frames."""
    out_pat = ((write_info or {}).get("output") or "").strip().replace("\\", "/")
    if not out_pat:
        return {"status": "no_output", "on_disk": 0, "total": 0, "max_frame_mtime": 0.0, "label": "No output path"}

    out_dir = os.path.dirname(out_pat)
    pat_bn = os.path.basename(out_pat)
    is_movie = bool((write_info or {}).get("movie"))
    listing = _scan_dir_cached(out_dir, dir_cache, cache_lock=cache_lock)

    if is_movie or not any(tok in pat_bn for tok in ("%", "#")):
        meta = listing.get(pat_bn)
        if not meta or meta[0] <= 0:
            return {"status": "unrendered", "on_disk": 0, "total": 1, "max_frame_mtime": 0.0, "label": "0/1 (Movie)"}
        outdated = bool(nk_mtime and meta[1] and float(nk_mtime) > float(meta[1]) + 2.0)
        return {
            "status": "outdated" if outdated else "done",
            "on_disk": 1,
            "total": 1,
            "max_frame_mtime": meta[1],
            "label": "1/1 (Outdated)" if outdated else "1/1 ✓",
        }

    f1 = int(first_frame)
    f2 = int(last_frame)
    if f2 < f1:
        f1, f2 = f2, f1
    total = max(1, f2 - f1 + 1)
    on_disk = 0
    max_mtime = 0.0
    if total <= 50000:
        for fr in range(f1, f2 + 1):
            fname = _expand_seq_name(pat_bn, fr)
            meta = listing.get(fname)
            if meta and meta[0] > 0:
                on_disk += 1
                if meta[1] > max_mtime:
                    max_mtime = meta[1]
    if on_disk == 0:
        return {"status": "unrendered", "on_disk": 0, "total": total, "max_frame_mtime": 0.0, "label": "0/%d" % total}

    outdated = bool(nk_mtime and max_mtime and float(nk_mtime) > float(max_mtime) + 2.0)
    if outdated:
        return {
            "status": "outdated",
            "on_disk": on_disk,
            "total": total,
            "max_frame_mtime": max_mtime,
            "label": "%d/%d (Outdated)" % (on_disk, total),
        }
    if on_disk < total:
        return {
            "status": "partial",
            "on_disk": on_disk,
            "total": total,
            "max_frame_mtime": max_mtime,
            "label": "%d/%d" % (on_disk, total),
        }
    return {
        "status": "done",
        "on_disk": on_disk,
        "total": total,
        "max_frame_mtime": max_mtime,
        "label": "%d/%d ✓" % (on_disk, total),
    }


def _pick_default_write_index(write_nodes):
    for i, w in enumerate(write_nodes or []):
        name = (w.get("name") or "").lower()
        if "autowrite" in name:
            return i
    return 0


def make_lightweight_entry(nk_path, mtime=None, size=None):
    """Build a ShotEntry from path + filesystem metadata only (0 file reads, 0 output-dir scans)."""
    norm = os.path.abspath(str(nk_path)).replace("\\", "/")
    if mtime is None or size is None:
        try:
            st = os.stat(norm)
            mtime = st.st_mtime
            size = st.st_size
        except OSError:
            return None
    ident = parse_script_identity(norm)
    return {
        "script_path": norm,
        "script_dir": os.path.dirname(norm),
        "script_name": os.path.basename(norm),
        "shot_name": ident["shot_name"],
        "department": ident["department"],
        "task_tag": ident["task_tag"],
        "version": ident["version"],
        "version_label": ident["version_label"],
        "group_key": ident["group_key"],
        "mtime": float(mtime),
        "size": int(size),
        "fps": 24.0,
        "format": "",
        "views": ["main"],
        "first_frame": None,
        "last_frame": None,
        "write_nodes": [],
        "selected_write_idx": 0,
        "parsed": False,
        "disk_status": {"status": "uninspected", "on_disk": 0, "total": 0, "max_frame_mtime": 0.0, "label": "-"},
        "all_versions": [],
    }


def inspect_nk_script(nk_path, dir_cache=None, mtime=None, size=None, cache_lock=None):
    """Parse one .nk script cleanly without Nuke GUI and attach identity + Write disk status."""
    norm = os.path.abspath(str(nk_path)).replace("\\", "/")
    if mtime is None or size is None:
        try:
            st = os.stat(norm)
            mtime = st.st_mtime
            size = st.st_size
        except OSError:
            return None
    try:
        parsed = trender_nk_parser.parse_nk_file(norm, include_disabled=False)
    except Exception:
        return None
    writes = parsed.get("write_nodes") or []
    if not writes:
        return None
    ident = parse_script_identity(norm)
    w_idx = _pick_default_write_index(writes)
    active_w = writes[w_idx]
    f1 = int(active_w.get("first") if active_w.get("limit") and active_w.get("first") is not None else parsed.get("first_frame", 1))
    f2 = int(active_w.get("last") if active_w.get("limit") and active_w.get("last") is not None else parsed.get("last_frame", 100))
    disk = check_write_disk_status(active_w, f1, f2, mtime, dir_cache=dir_cache, cache_lock=cache_lock)
    return {
        "script_path": norm,
        "script_dir": os.path.dirname(norm),
        "script_name": os.path.basename(norm),
        "shot_name": ident["shot_name"],
        "department": ident["department"],
        "task_tag": ident["task_tag"],
        "version": ident["version"],
        "version_label": ident["version_label"],
        "group_key": ident["group_key"],
        "mtime": float(mtime),
        "size": int(size),
        "fps": parsed.get("fps", 24.0),
        "format": parsed.get("format", ""),
        "views": parsed.get("views") or ["main"],
        "first_frame": f1,
        "last_frame": f2,
        "write_nodes": writes,
        "selected_write_idx": w_idx,
        "parsed": True,
        "disk_status": disk,
        "all_versions": [],
    }


# ---------------------------------------------------------------------------
# Persistent CSV Index Cache
# ---------------------------------------------------------------------------

def cache_csv_path(root_dir):
    norm_root = os.path.normcase(os.path.abspath(str(root_dir or ""))).replace("\\", "/")
    digest = hashlib.sha1(norm_root.encode("utf-8", errors="replace")).hexdigest()[:16]
    return trender_paths.settings_dir() / "batch_scan_cache" / ("%s.csv" % digest)


def _entry_to_csv_row(ent):
    return {
        "script_path": ent.get("script_path", ""),
        "script_dir": ent.get("script_dir") or os.path.dirname(ent.get("script_path", "")),
        "shot_name": ent.get("shot_name", ""),
        "department": ent.get("department", "other"),
        "version": int(ent.get("version") or 0),
        "version_label": ent.get("version_label", "-"),
        "mtime": "%.3f" % float(ent.get("mtime") or 0.0),
        "size": int(ent.get("size") or 0),
        "fps": float(ent.get("fps") or 24.0),
        "format": ent.get("format", ""),
        "first_frame": "" if ent.get("first_frame") is None else int(ent["first_frame"]),
        "last_frame": "" if ent.get("last_frame") is None else int(ent["last_frame"]),
        "selected_write_idx": int(ent.get("selected_write_idx") or 0),
        "parsed": "1" if ent.get("parsed") else "0",
        "write_nodes_json": json.dumps(ent.get("write_nodes") or [], ensure_ascii=False),
        "disk_status_json": json.dumps(ent.get("disk_status") or {}, ensure_ascii=False),
    }


def export_scan_csv(dest_csv_path, entries):
    """Write scan entries to any .csv path atomically."""
    dest = Path(dest_csv_path)
    dest.parent.mkdir(parents=True, exist_ok=True)
    tmp = dest.with_suffix(".csv.tmp")
    with open(tmp, "w", encoding="utf-8", newline="") as fh:
        writer = csv.DictWriter(fh, fieldnames=CSV_COLUMNS)
        writer.writeheader()
        for ent in (entries or []):
            writer.writerow(_entry_to_csv_row(ent))
    os.replace(tmp, dest)
    return dest


def save_scan_cache_csv(root_dir, entries, csv_path=None):
    target = Path(csv_path) if csv_path else cache_csv_path(root_dir)
    return export_scan_csv(target, entries)


def load_scan_cache_csv(root_dir, csv_path=None):
    """Reload cached ShotEntry dicts from disk CSV in milliseconds."""
    target = Path(csv_path) if csv_path else cache_csv_path(root_dir)
    if not target.is_file():
        return []
    entries = []
    try:
        with open(target, "r", encoding="utf-8", newline="") as fh:
            reader = csv.DictReader(fh)
            for row in reader:
                spath = (row.get("script_path") or "").strip().replace("\\", "/")
                if not spath:
                    continue
                ident = parse_script_identity(spath)
                writes = json.loads(row.get("write_nodes_json") or "[]")
                disk = json.loads(row.get("disk_status_json") or "{}")
                is_parsed = str(row.get("parsed", "")).strip() in ("1", "true", "True") or bool(writes)
                f1_raw = row.get("first_frame")
                f2_raw = row.get("last_frame")
                ent = {
                    "script_path": spath,
                    "script_dir": (row.get("script_dir") or os.path.dirname(spath)).replace("\\", "/"),
                    "script_name": os.path.basename(spath),
                    "shot_name": ident["shot_name"] if ident["shot_name"] else (row.get("shot_name") or ""),
                    "department": row.get("department") or ident["department"],
                    "task_tag": ident["task_tag"],
                    "version": int(row.get("version") or ident["version"]),
                    "version_label": row.get("version_label") or ident["version_label"],
                    "group_key": ident["group_key"],
                    "mtime": float(row.get("mtime") or 0.0),
                    "size": int(row.get("size") or 0),
                    "fps": float(row.get("fps") or 24.0),
                    "format": row.get("format") or "",
                    "views": writes[0].get("views") if writes and writes[0].get("views") else ["main"],
                    "first_frame": int(f1_raw) if f1_raw not in ("", None) else None,
                    "last_frame": int(f2_raw) if f2_raw not in ("", None) else None,
                    "write_nodes": writes,
                    "selected_write_idx": int(row.get("selected_write_idx") or 0),
                    "parsed": is_parsed,
                    "disk_status": disk or {"status": "uninspected", "on_disk": 0, "total": 0, "label": "-"},
                    "all_versions": [],
                }
                entries.append(ent)
    except Exception:
        return []
    return entries


# ---------------------------------------------------------------------------
# Multi-Threaded Directory Walk & Parallel Inspection
# ---------------------------------------------------------------------------

def _walk_nk_parallel(root_dir, recursive=True, strict=True, cancel_event=None, max_workers=24):
    """Concurrently traverse root_dir via os.scandir, pruning SKIP_DIR_NAMES for SMB/NAS speed."""
    root = os.path.abspath(str(root_dir)).replace("\\", "/")
    found = []
    if not recursive:
        try:
            with os.scandir(root) as it:
                for entry in it:
                    if cancel_event is not None and cancel_event.is_set():
                        return []
                    try:
                        if entry.is_file(follow_symlinks=False):
                            full = entry.path.replace("\\", "/")
                            if not should_skip_nk(full, root_dir=root, strict=strict):
                                st = entry.stat()
                                found.append((full, st.st_mtime, st.st_size))
                    except OSError:
                        pass
        except OSError:
            return []
        return found

    dir_queue = [root]
    q_lock = threading.Lock()
    active_futs = set()

    def _scan_one_dir(d):
        sub_dirs = []
        files = []
        if cancel_event is not None and cancel_event.is_set():
            return sub_dirs, files
        try:
            with os.scandir(d) as it:
                for entry in it:
                    try:
                        if entry.is_dir(follow_symlinks=False):
                            dlow = entry.name.lower()
                            if dlow not in SKIP_DIR_NAMES and not entry.name.startswith("."):
                                sub_dirs.append(entry.path)
                        elif entry.is_file(follow_symlinks=False):
                            full = entry.path.replace("\\", "/")
                            if not should_skip_nk(full, root_dir=root, strict=strict):
                                st = entry.stat()
                                files.append((full, st.st_mtime, st.st_size))
                    except OSError:
                        pass
        except OSError:
            pass
        return sub_dirs, files

    with ThreadPoolExecutor(max_workers=max_workers) as pool:
        while dir_queue or active_futs:
            if cancel_event is not None and cancel_event.is_set():
                return []
            while dir_queue:
                d = dir_queue.pop()
                active_futs.add(pool.submit(_scan_one_dir, d))
            if not active_futs:
                break
            done_set = []
            for fut in as_completed(list(active_futs)):
                done_set.append(fut)
                try:
                    subs, files = fut.result()
                    if subs:
                        dir_queue.extend(subs)
                    if files:
                        with q_lock:
                            found.extend(files)
                except Exception:
                    pass
                break  # wake immediately to submit newly discovered sub_dirs
            for fut in done_set:
                active_futs.discard(fut)
    return found


def _prefetch_output_dirs_parallel(entries, max_workers=16):
    """Scan unique active Write output directories concurrently into a shared dir_cache."""
    dir_cache = {}
    cache_lock = threading.Lock()
    out_dirs = set()
    for ent in (entries or []):
        writes = ent.get("write_nodes") or []
        if not writes:
            continue
        w_idx = min(max(0, int(ent.get("selected_write_idx") or 0)), len(writes) - 1)
        out_pat = (writes[w_idx].get("output") or "").strip().replace("\\", "/")
        if out_pat:
            out_dirs.add(os.path.dirname(out_pat))
    if not out_dirs:
        return dir_cache, cache_lock
    with ThreadPoolExecutor(max_workers=min(max_workers, max(1, len(out_dirs)))) as pool:
        futs = [pool.submit(_scan_dir_cached, d, dir_cache, cache_lock) for d in out_dirs]
        for f in futs:
            try:
                f.result()
            except Exception:
                pass
    return dir_cache, cache_lock


def _inspect_entries_parallel(file_records, prev_by_path=None, parse_contents=False,
                              cancel_event=None, progress_cb=None, max_workers=16):
    """Reuse unchanged cached entries by (mtime, size). By default (parse_contents=False) only builds
    lightweight filename/stat entries (0 file opens); only parses .nk contents when parse_contents=True."""
    prev_map = prev_by_path or {}
    reused = []
    to_build = []
    seen_keys = set()

    for spath, mtime, size in (file_records or []):
        k = os.path.normcase(spath)
        if k in seen_keys:
            continue
        seen_keys.add(k)
        cached = prev_map.get(k)
        if (
            cached
            and int(cached.get("size", -1)) == int(size)
            and abs(float(cached.get("mtime", 0.0)) - float(mtime)) < 0.02
            and (not parse_contents or cached.get("parsed"))
        ):
            reused.append(dict(cached))
        else:
            to_build.append((spath, mtime, size))

    built_entries = []
    total_build = len(to_build)
    if to_build:
        if not parse_contents:
            for spath, mt, sz in to_build:
                if cancel_event is not None and cancel_event.is_set():
                    break
                ent = make_lightweight_entry(spath, mtime=mt, size=sz)
                if ent:
                    built_entries.append(ent)
        else:
            done_count = [0]
            cnt_lock = threading.Lock()

            def _parse_task(rec):
                spath, mt, sz = rec
                if cancel_event is not None and cancel_event.is_set():
                    return None
                ent = inspect_nk_script(spath, dir_cache=None, mtime=mt, size=sz)
                if progress_cb:
                    with cnt_lock:
                        done_count[0] += 1
                        progress_cb(done_count[0], total_build, os.path.basename(spath))
                return ent

            with ThreadPoolExecutor(max_workers=min(max_workers, max(1, total_build))) as pool:
                futs = [pool.submit(_parse_task, rec) for rec in to_build]
                for fut in as_completed(futs):
                    if cancel_event is not None and cancel_event.is_set():
                        break
                    try:
                        ent = fut.result()
                        if ent:
                            built_entries.append(ent)
                    except Exception:
                        pass

    all_entries = reused + built_entries
    # Only scan output directories when entries already carry parsed Write nodes
    if parse_contents and any(e.get("write_nodes") for e in all_entries):
        dir_cache, cache_lock = _prefetch_output_dirs_parallel(all_entries, max_workers=max_workers)
        for ent in all_entries:
            writes = ent.get("write_nodes") or []
            if writes and ent.get("parsed"):
                w_idx = min(max(0, int(ent.get("selected_write_idx") or 0)), len(writes) - 1)
                ent["disk_status"] = check_write_disk_status(
                    writes[w_idx], ent.get("first_frame") or 1, ent.get("last_frame") or 100,
                    ent.get("mtime", 0.0), dir_cache=dir_cache, cache_lock=cache_lock,
                )

    all_entries.sort(key=lambda e: (e["shot_name"].lower(), e["department"], -int(e.get("version") or 0), -float(e.get("mtime") or 0.0)))
    return all_entries, len(reused), len(built_entries)


def hydrate_entries_parallel(entries, cancel_event=None, progress_cb=None, max_workers=16):
    """Lazy-parse .nk contents and check on-disk frames ONLY for the supplied entries list."""
    target = list(entries or [])
    to_parse = [e for e in target if not e.get("parsed")]
    total = len(to_parse)
    if to_parse:
        done_count = [0]
        cnt_lock = threading.Lock()

        def _parse_ent(ent):
            if cancel_event is not None and cancel_event.is_set():
                return None
            fresh = inspect_nk_script(ent["script_path"], mtime=ent.get("mtime"), size=ent.get("size"))
            if progress_cb:
                with cnt_lock:
                    done_count[0] += 1
                    progress_cb(done_count[0], total, ent.get("script_name", ""))
            return ent, fresh

        with ThreadPoolExecutor(max_workers=min(max_workers, max(1, total))) as pool:
            futs = [pool.submit(_parse_ent, e) for e in to_parse]
            for fut in as_completed(futs):
                if cancel_event is not None and cancel_event.is_set():
                    break
                try:
                    res = fut.result()
                    if not res:
                        continue
                    ent, fresh = res
                    keep_vers = ent.get("all_versions") or []
                    if fresh:
                        ent.update(fresh)
                    else:
                        ent["parsed"] = True
                        ent["disk_status"] = {"status": "no_output", "on_disk": 0, "total": 0, "label": "No Writes"}
                    ent["all_versions"] = keep_vers
                except Exception:
                    pass

    dir_cache, cache_lock = _prefetch_output_dirs_parallel(target, max_workers=max_workers)
    for ent in target:
        writes = ent.get("write_nodes") or []
        if writes and ent.get("parsed"):
            w_idx = min(max(0, int(ent.get("selected_write_idx") or 0)), len(writes) - 1)
            ent["disk_status"] = check_write_disk_status(
                writes[w_idx], ent.get("first_frame") or 1, ent.get("last_frame") or 100,
                ent.get("mtime", 0.0), dir_cache=dir_cache, cache_lock=cache_lock,
            )
    return target


def scan_nk_files(nk_paths, strict=False, parse_contents=False, cancel_event=None, progress_cb=None):
    """Inspect a list of explicit .nk file paths concurrently."""
    recs = []
    seen = set()
    for p in (nk_paths or []):
        norm = os.path.abspath(str(p)).replace("\\", "/")
        k = os.path.normcase(norm)
        if k in seen or should_skip_nk(norm, root_dir=None, strict=strict):
            continue
        try:
            st = os.stat(norm)
            seen.add(k)
            recs.append((norm, st.st_mtime, st.st_size))
        except OSError:
            pass
    entries, _reused, _parsed = _inspect_entries_parallel(
        recs, prev_by_path=None, parse_contents=parse_contents, cancel_event=cancel_event, progress_cb=progress_cb,
    )
    return entries


def quick_refresh_from_cache(root_dir, strict=True, parse_contents=False, cancel_event=None, progress_cb=None):
    """Scan ONLY the directories already known from CSV cache (+1 parent level for new dept folders)
    so opening Batch Shots and picking up a newly saved version completes in milliseconds."""
    t0 = time.time()
    cached_entries = load_scan_cache_csv(root_dir)
    if not cached_entries:
        entries = scan_nk_folder(
            root_dir, recursive=True, strict=strict, use_cache=False, force_full=True,
            parse_contents=parse_contents, cancel_event=cancel_event, progress_cb=progress_cb,
        )
        return entries, {
            "mode": "full",
            "cached_hits": 0,
            "parsed_new": len(entries),
            "removed": 0,
            "elapsed": round(time.time() - t0, 3),
        }

    root = os.path.abspath(str(root_dir)).replace("\\", "/")
    prev_by_path = {os.path.normcase(e["script_path"]): e for e in cached_entries}
    known_dirs = set()
    for e in cached_entries:
        sd = e.get("script_dir") or os.path.dirname(e["script_path"])
        if sd:
            known_dirs.add(sd)
            parent = os.path.dirname(sd)
            pbase = os.path.basename(parent).lower()
            if pbase in ("cmp", "comp", "prep", "scenefiles", "nuke"):
                try:
                    with os.scandir(parent) as it:
                        for sub in it:
                            if sub.is_dir(follow_symlinks=False) and sub.name.lower() not in SKIP_DIR_NAMES:
                                known_dirs.add(sub.path.replace("\\", "/"))
                except OSError:
                    pass

    file_records = []
    rec_lock = threading.Lock()

    def _scan_known_dir(d):
        if cancel_event is not None and cancel_event.is_set():
            return
        local_recs = []
        try:
            with os.scandir(d) as it:
                for entry in it:
                    try:
                        if entry.is_file(follow_symlinks=False):
                            full = entry.path.replace("\\", "/")
                            if not should_skip_nk(full, root_dir=root, strict=strict):
                                st = entry.stat()
                                local_recs.append((full, st.st_mtime, st.st_size))
                    except OSError:
                        pass
        except OSError:
            return
        if local_recs:
            with rec_lock:
                file_records.extend(local_recs)

    with ThreadPoolExecutor(max_workers=min(24, max(1, len(known_dirs)))) as pool:
        futs = [pool.submit(_scan_known_dir, d) for d in known_dirs]
        for fut in futs:
            try:
                fut.result()
            except Exception:
                pass

    entries, reused_n, parsed_n = _inspect_entries_parallel(
        file_records, prev_by_path=prev_by_path, parse_contents=parse_contents,
        cancel_event=cancel_event, progress_cb=progress_cb,
    )
    removed_n = max(0, len(prev_by_path) - reused_n)
    if not (cancel_event is not None and cancel_event.is_set()):
        try:
            save_scan_cache_csv(root_dir, entries)
        except Exception:
            pass
    return entries, {
        "mode": "quick",
        "cached_hits": reused_n,
        "parsed_new": parsed_n,
        "removed": removed_n,
        "elapsed": round(time.time() - t0, 3),
    }


def scan_nk_folder(root_dir, recursive=True, strict=True, use_cache=True, force_full=False,
                   parse_contents=False, cancel_event=None, progress_cb=None, stats_out=None):
    """Multi-threaded .nk folder scanner. By default (parse_contents=False) builds filename-only list
    from os.scandir + CSV cache with 0 .nk opens."""
    root = str(root_dir or "").strip()
    if not root or not os.path.isdir(root):
        return []
    t0 = time.time()
    if use_cache and not force_full and cache_csv_path(root).is_file():
        entries, st = quick_refresh_from_cache(
            root, strict=strict, parse_contents=parse_contents,
            cancel_event=cancel_event, progress_cb=progress_cb,
        )
        if stats_out is not None:
            stats_out.update(st)
        return entries

    prev_entries = load_scan_cache_csv(root) if use_cache else []
    prev_by_path = {os.path.normcase(e["script_path"]): e for e in prev_entries}
    file_records = _walk_nk_parallel(root, recursive=recursive, strict=strict, cancel_event=cancel_event)
    if cancel_event is not None and cancel_event.is_set():
        return []
    entries, reused_n, parsed_n = _inspect_entries_parallel(
        file_records, prev_by_path=prev_by_path, parse_contents=parse_contents,
        cancel_event=cancel_event, progress_cb=progress_cb,
    )
    if not (cancel_event is not None and cancel_event.is_set()):
        try:
            save_scan_cache_csv(root, entries)
        except Exception:
            pass
    if stats_out is not None:
        stats_out.update({
            "mode": "full",
            "cached_hits": reused_n,
            "parsed_new": parsed_n,
            "removed": max(0, len(prev_by_path) - reused_n),
            "elapsed": round(time.time() - t0, 3),
        })
    return entries


def group_latest_versions(entries):
    """Group scripts by (shot, dept, base_stem), returning the latest entry per group with all_versions attached."""
    groups = {}
    for ent in (entries or []):
        k = ent["group_key"]
        groups.setdefault(k, []).append(ent)
    representatives = []
    for _k, vers in groups.items():
        vers.sort(key=lambda e: (int(e.get("version") or 0), float(e.get("mtime") or 0.0)), reverse=True)
        for v in vers:
            v["all_versions"] = vers
        representatives.append(vers[0])
    representatives.sort(key=lambda e: (e["shot_name"].lower(), e["department"], e["script_name"].lower()))
    return representatives


def matches_search_query(ent, query):
    """Multi-keyword AND search across shot_name, task_tag, script_name, and script_path.
    Splits on ',', '*', or whitespace so 'R1,tom' or 'R1*tom' matches any path/name containing both."""
    tokens = [t for t in re.split(r"[,*\s]+", str(query or "").strip().lower()) if t]
    if not tokens:
        return True
    hay = "%s %s %s %s" % (
        ent.get("shot_name", ""),
        ent.get("task_tag", ""),
        ent.get("script_name", ""),
        ent.get("script_path", ""),
    )
    hay_low = hay.lower()
    return all(tok in hay_low for tok in tokens)


def match_shot_list(entries, raw_text):
    """Match newline/comma/space-separated shot codes or paths against entries; return matching script_paths."""
    tokens = []
    for line in str(raw_text or "").replace(",", "\n").replace(";", "\n").splitlines():
        tok = line.strip().strip('"').strip("'")
        if tok:
            if ("/" in tok or "\\" in tok) and os.path.exists(tok):
                tokens.append(tok.lower().replace("\\", "/"))
            else:
                for sub in tok.split():
                    if sub.strip():
                        tokens.append(sub.strip().lower())
    if not tokens:
        return set()
    matched_paths = set()
    for ent in (entries or []):
        shot_low = ent.get("shot_name", "").lower()
        name_low = ent.get("script_name", "").lower()
        path_low = ent.get("script_path", "").lower().replace("\\", "/")
        stem_low = os.path.splitext(name_low)[0]
        for tok in tokens:
            if tok == shot_low or tok in shot_low or tok in stem_low or tok in path_low:
                matched_paths.add(ent["script_path"])
                break
    return matched_paths
