# -*- coding: utf-8 -*-
r"""Smart Nuke Local Cache & Pre-Localizer for TRender+ (Python 2.7 & 3.x compatible).

Only touches Read-like nodes pointing to NETWORK_REMOTE drives (e.g. W:\, Y:\) or UNC
paths (//server/...). Local SSD paths (e.g. E:\_2026\...) are NEVER remapped or copied.

Works across Nuke 12, Nuke 13, and Nuke 14-18 (even where --use-local-file-cache does not exist).
"""

from __future__ import print_function

import ctypes
import glob
import os
import re
import shutil
import subprocess
import sys

_DRIVE_REMOTE = 4
_NET_FSTYPES = ("smbfs", "nfs", "nfs4", "cifs", "smb3", "afpfs", "webdav", "fuse.sshfs", "fuse.rclone", "9p")
_POSIX_NET_MOUNTS_CACHE = None


def _posix_network_mounts():
    """Return list of POSIX mount points backed by network filesystems (cached per process)."""
    global _POSIX_NET_MOUNTS_CACHE
    if _POSIX_NET_MOUNTS_CACHE is not None:
        return _POSIX_NET_MOUNTS_CACHE
    mounts = []
    if sys.platform.startswith("linux") and os.path.isfile("/proc/mounts"):
        try:
            with open("/proc/mounts", "rb") as fh:
                for line in fh.read().decode("utf-8", errors="replace").splitlines():
                    parts = line.split()
                    if len(parts) >= 3 and parts[2].lower() in _NET_FSTYPES:
                        mounts.append(parts[1].rstrip("/") or "/")
        except Exception:
            pass
    elif sys.platform == "darwin":
        try:
            out = subprocess.check_output(["mount"], stderr=subprocess.PIPE)
            for line in out.decode("utf-8", errors="replace").splitlines():
                m = re.search(r"\son\s+(.+?)\s+\(([^)]+)\)", line)
                if m:
                    mp, opts = m.group(1).strip(), m.group(2).lower()
                    if any(fs in opts for fs in _NET_FSTYPES):
                        mounts.append(mp.rstrip("/") or "/")
        except Exception:
            pass
    _POSIX_NET_MOUNTS_CACHE = sorted(set(mounts), key=len, reverse=True)
    return _POSIX_NET_MOUNTS_CACHE


def parse_network_prefixes(raw):
    """Parse user-configured network mount prefixes (comma, semicolon, or newline separated)."""
    if not raw:
        return []
    if isinstance(raw, (list, tuple)):
        items = raw
    else:
        items = re.split(r"[,;\r\n]+", str(raw))
    out = []
    for item in items:
        norm = str(item).replace("\\", "/").strip().rstrip("/")
        if norm:
            out.append(norm)
    return out


def is_network_path(path, extra_network_prefixes=None):
    """Return True if path is a UNC share, Windows NETWORK_REMOTE drive,
    POSIX network mount (macOS/Linux), or matches extra_network_prefixes.
    """
    if not path:
        return False
    norm = str(path).replace("\\", "/").strip()
    if norm.startswith("//"):
        return True
    for pref in parse_network_prefixes(extra_network_prefixes):
        if norm == pref or norm.startswith(pref + "/"):
            return True
        if sys.platform == "win32" and norm.lower().startswith(pref.lower() + "/"):
            return True
    if sys.platform == "win32" and len(norm) >= 2 and norm[1] == ":":
        try:
            drive_root = norm[0].upper() + ":\\"
            dtype = ctypes.windll.kernel32.GetDriveTypeW(drive_root)
            return dtype == _DRIVE_REMOTE
        except Exception:
            return False
    if sys.platform != "win32" and norm.startswith("/"):
        for mp in _posix_network_mounts():
            if mp != "/" and (norm == mp or norm.startswith(mp + "/")):
                return True
    return False


def _os_local_cache_override(settings=None):
    cfg = settings or {}
    if sys.platform == "win32":
        key = "local_cache_win"
    elif sys.platform == "darwin":
        key = "local_cache_mac"
    else:
        key = "local_cache_linux"
    return str(cfg.get(key) or "").strip().replace("\\", "/").rstrip("/")


def resolve_local_cache_root(settings=None, nuke_version="", nuke_exe=""):
    """Pick the configured local cache root for the current OS, or auto-detect from ~/.nuke/preferences*.nk."""
    override = _os_local_cache_override(settings)
    if override:
        return override
    return detect_nuke_local_cache_root(nuke_version, nuke_exe=nuke_exe)


def detect_nuke_local_cache_root(nuke_version="", nuke_exe=""):
    """Read localCachePath from ~/.nuke/preferences*.nk (matching nuke_version or nuke_exe first)."""
    nuke_dir = os.path.join(os.path.expanduser("~"), ".nuke")
    if not os.path.isdir(nuke_dir):
        return ""

    prefs = sorted(glob.glob(os.path.join(nuke_dir, "preferences*.nk")), reverse=True)
    ver_hint = str(nuke_version or "")
    if not re.search(r"\d+\.\d+", ver_hint) and nuke_exe:
        ver_hint = os.path.basename(str(nuke_exe))
    m_ver = re.search(r"(\d+\.\d+)", ver_hint)
    if m_ver:
        exact = os.path.join(nuke_dir, "preferences%s.nk" % m_ver.group(1))
        if os.path.isfile(exact):
            prefs = [exact] + [p for p in prefs if p != exact]

    first_val = ""
    for pref in prefs:
        try:
            with open(pref, "rb") as fh:
                text = fh.read().decode("utf-8", errors="replace")
            m = re.search(r'^\s*localCachePath\s+"?([^\r\n"]+)', text, re.M)
            if m:
                val = m.group(1).strip().strip('"').replace("\\", "/").rstrip("/")
                if not val:
                    continue
                if not first_val:
                    first_val = val
                if m_ver and pref == prefs[0]:
                    return val
                if os.path.isdir(val):
                    return val
        except Exception:
            pass
    return first_val


def map_to_local_cache_path(network_path, cache_root):
    """Map W:/Project/shot.%04d.exr -> E:/~nukecache/W_/Project/shot.%04d.exr
    or //hkrender/r/shot.%04d.exr -> E:/~nukecache/__hkrender/r/shot.%04d.exr
    matching Foundry Nuke's exact localization directory layout.
    """
    if not network_path or not cache_root:
        return ""
    norm = str(network_path).replace("\\", "/").strip()
    root = str(cache_root).replace("\\", "/").rstrip("/")
    if norm.startswith("//"):
        rel = "__" + norm[2:].lstrip("/")
        return root + "/" + rel
    if len(norm) >= 3 and norm[1] == ":":
        drive = norm[0].upper() + "_"
        rest = norm[2:].lstrip("/")
        return root + "/" + drive + "/" + rest
    if norm.startswith("/"):
        return root + "/" + norm.lstrip("/")
    return ""


def _frame_file(pattern, frame):
    """Expand #### or %04d pattern for one frame."""
    if not pattern:
        return ""
    p = str(pattern)
    m_pct = re.search(r"%0?(\d*)d", p)
    if m_pct:
        pad = int(m_pct.group(1) or 1)
        return p[:m_pct.start()] + ("%0*d" % (pad, int(frame))) + p[m_pct.end():]
    m_hash = re.search(r"(#+)", p)
    if m_hash:
        pad = len(m_hash.group(1))
        return p[:m_hash.start()] + ("%0*d" % (pad, int(frame))) + p[m_hash.end():]
    return p


def _valid_local_frame(loc_file):
    """True if loc_file exists, is non-empty, and (for .exr) starts with the OpenEXR magic header."""
    if not loc_file or not os.path.isfile(loc_file):
        return False
    try:
        lst = os.stat(loc_file)
        if lst.st_size <= 0:
            return False
        if loc_file.lower().endswith(".exr"):
            with open(loc_file, "rb") as fh:
                if fh.read(4) != b"\x76\x2f\x31\x01":
                    return False
        return True
    except OSError:
        return False


def _cache_entry_fresh(net_file, loc_file):
    """True if loc_file is valid locally and is not older/smaller than net_file (when net_file is reachable)."""
    if not _valid_local_frame(loc_file):
        return False
    try:
        lst = os.stat(loc_file)
        if net_file and os.path.isfile(net_file):
            nst = os.stat(net_file)
            if lst.st_size != nst.st_size or lst.st_mtime + 2.0 < nst.st_mtime:
                return False
        return True
    except OSError:
        return False


def redirect_network_reads_in_nuke(nuke_mod, cache_root, frames_to_check=None, extra_network_prefixes=None):
    """Inside a Nuke worker: redirect Read/DeepRead/ReadGeo nodes from network to localCachePath
    ONLY when path is NETWORK_REMOTE/UNC/POSIX-mount and a fresh localized copy exists on disk.
    Local SSD paths are untouched. Returns list of log strings.
    """
    logs = []
    if not cache_root:
        return logs

    sample_frames = list(frames_to_check or [])[:5]
    try:
        nodes = nuke_mod.allNodes(recurseGroups=True)
    except TypeError:
        nodes = nuke_mod.allNodes()

    for node in nodes:
        if node.Class() not in ("Read", "DeepRead", "ReadGeo", "ReadGeo2"):
            continue
        knob = node.knob("file")
        if knob is None:
            continue
        raw = (knob.value() or "").strip()
        if not raw or not is_network_path(raw, extra_network_prefixes=extra_network_prefixes):
            continue

        mapped = map_to_local_cache_path(raw, cache_root)
        if not mapped:
            continue

        if _frame_file(raw, 1) == raw:
            node_samples = [1]
            all_local_frames = [1]
        else:
            try:
                nf1 = int(node["first"].value())
                nf2 = int(node["last"].value())
                if nf2 < nf1:
                    nf1, nf2 = nf2, nf1
                node_samples = sorted(set([nf1, (nf1 + nf2) // 2, nf2]))
                if (nf2 - nf1) <= 5000:
                    all_local_frames = list(range(nf1, nf2 + 1))
                else:
                    all_local_frames = node_samples
            except Exception:
                node_samples = sample_frames or [1]
                all_local_frames = node_samples

        all_ok = True
        checked = 0
        bad_reason = ""
        for fr in node_samples:
            nf = _frame_file(raw, fr)
            lf = _frame_file(mapped, fr)
            if nf and not os.path.isfile(nf) and not os.path.isfile(lf):
                continue
            checked += 1
            if not _cache_entry_fresh(nf, lf):
                all_ok = False
                bad_reason = "stale/corrupt at frame %s" % fr
                break

        if all_ok and checked > 0:
            for fr in all_local_frames:
                lf = _frame_file(mapped, fr)
                if not _valid_local_frame(lf):
                    all_ok = False
                    bad_reason = "missing/corrupt local frame %s" % fr
                    break

        if all_ok and checked > 0:
            try:
                knob.setValue(mapped)
                logs.append("Local Cache HIT -> %s (%s)" % (node.fullName(), mapped))
            except Exception as exc:
                logs.append("Local Cache setValue skipped on %s: %s" % (node.fullName(), exc))
        else:
            why = (" [%s]" % bad_reason) if bad_reason else ""
            logs.append("Local Cache MISS%s (%s) -> %s (reading from network: %s)" % (why, cache_root, node.fullName(), raw))
    return logs


def pre_localize_script_reads(script_path, first_frame, last_frame, cache_root, max_workers=6, on_note=None, extra_network_prefixes=None):
    """Before spawning workers (when Auto-Update Localization is enabled):
    Copy missing/outdated network Read frames into Nuke's localCachePath in parallel once,
    so all workers hit local NVMe SSD instead of saturating the 1 Gbps network.
    """
    if not script_path or not os.path.isfile(script_path) or not cache_root:
        return 0
    try:
        with open(script_path, "rb") as fh:
            txt = fh.read().decode("utf-8", errors="replace")
    except Exception:
        return 0

    read_blocks = re.findall(r"^(?:Read|DeepRead|ReadGeo2?)\s*\{([^}]*)\}", txt, re.M)
    tasks = []
    for blk in read_blocks:
        m_file = re.search(r'^\s*file\s+"?([^\r\n"]+)', blk, re.M)
        if not m_file:
            continue
        raw = m_file.group(1).strip().strip('"')
        if not is_network_path(raw, extra_network_prefixes=extra_network_prefixes):
            continue
        mapped = map_to_local_cache_path(raw, cache_root)
        if not mapped:
            continue

        # Check static file vs sequence
        if _frame_file(raw, 1) == raw:
            if not _cache_entry_fresh(raw, mapped):
                tasks.append((raw, mapped))
        else:
            for fr in range(int(first_frame), int(last_frame) + 1):
                nf = _frame_file(raw, fr)
                lf = _frame_file(mapped, fr)
                if os.path.isfile(nf) and not _cache_entry_fresh(nf, lf):
                    tasks.append((nf, lf))

    if not tasks:
        return 0

    if on_note:
        on_note("Pre-localizing %d network frame(s) into %s…" % (len(tasks), cache_root), "ev")

    copied = [0]

    def _copy_one(pair):
        src, dst = pair
        parent = os.path.dirname(dst)
        if not os.path.isdir(parent):
            try:
                os.makedirs(parent)
            except OSError:
                pass
        tmp = dst + ".jkr_tmp"
        shutil.copy2(src, tmp)
        os.replace(tmp, dst)
        return 1

    with __import__("concurrent.futures").futures.ThreadPoolExecutor(max_workers=max_workers) as pool:
        for res in pool.map(_copy_one, tasks):
            copied[0] += res

    if on_note and copied[0]:
        on_note("Pre-localized %d frame(s) to NVMe cache (%s)" % (copied[0], cache_root), "ok")
    return copied[0]
