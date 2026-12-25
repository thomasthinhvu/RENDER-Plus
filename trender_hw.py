# -*- coding: utf-8 -*-
"""Deep hardware control, WDDM Shared GPU Memory tracking, Hybrid P/E-core affinity,
and hardware-aware script profiling for TRender+.
"""

import ctypes
import os
import re
import subprocess
import sys
from pathlib import Path

TEMPORAL_OFX_KEYWORDS = (
    "neatvideo",
    "kronos",
    "opticalflow",
    "smartvector",
    "vector",
    "inpaint",
    "copycat",
    "inference",
    "motionblur",
    "zdefocus",
    "denoise",
    "pgbokeh",
    "furnace",
)

GPU_NODE_KEYWORDS = TEMPORAL_OFX_KEYWORDS + (
    "blink",
    "gpu",
    "defocus",
    "convolve",
    "scanline",
    "ray",
)


def nuke_major_version(nuke_exe="", nuke_version=""):
    """Extract major Nuke version integer (e.g. 13, 16, 17), or 0 if unknown."""
    for src in (str(nuke_version or ""), os.path.basename(str(nuke_exe or ""))):
        m = re.search(r"(\d{2})(?:\.\d+)?", src)
        if m:
            return int(m.group(1))
    return 0


# ----------------------------------------------------------------------
# Hybrid CPU Topology (P-Cores vs E-Cores) & Affinity Pinning
# ----------------------------------------------------------------------
_TOPOLOGY_CACHE = None


def hybrid_cpu_topology():
    """Return dict with p_threads (list[int]), e_threads (list[int]), all_threads (list[int]).
    On Windows 11/10 with Intel 12th+ gen hybrid CPUs, queries GetLogicalProcessorInformationEx
    Relationship=RelationProcessorCore (0) for EfficiencyClass + GroupMask.
    """
    global _TOPOLOGY_CACHE
    if _TOPOLOGY_CACHE is not None:
        return dict(_TOPOLOGY_CACHE)

    total = os.cpu_count() or 8
    all_ids = list(range(total))
    result = {"p_threads": list(all_ids), "e_threads": [], "all_threads": all_ids, "is_hybrid": False}

    if sys.platform != "win32":
        _TOPOLOGY_CACHE = result
        return dict(result)

    try:
        from ctypes import wintypes

        kernel = ctypes.WinDLL("kernel32", use_last_error=True)
        size = wintypes.DWORD(0)
        kernel.GetLogicalProcessorInformationEx(0, None, ctypes.byref(size))  # RelationProcessorCore = 0
        if size.value <= 0:
            _TOPOLOGY_CACHE = result
            return dict(result)

        buf = ctypes.create_string_buffer(size.value)
        if not kernel.GetLogicalProcessorInformationEx(0, buf, ctypes.byref(size)):
            _TOPOLOGY_CACHE = result
            return dict(result)

        raw = buf.raw
        at = 0
        cores = []  # (efficiency_class, group, mask)
        while at + 8 <= size.value:
            kind = int.from_bytes(raw[at : at + 4], "little")
            step = int.from_bytes(raw[at + 4 : at + 8], "little")
            if step <= 0:
                break
            if kind == 0 and at + 32 <= size.value:
                eff_class = raw[at + 9]
                group_count = int.from_bytes(raw[at + 30 : at + 32], "little")
                # GROUP_AFFINITY starts at offset 32: Mask (8 bytes on 64-bit), Group (2 bytes), Reserved (6)
                ptr_sz = ctypes.sizeof(ctypes.c_void_p)
                off = at + 32
                for _ in range(min(group_count, 1)):
                    if off + ptr_sz + 2 <= at + step:
                        mask = int.from_bytes(raw[off : off + ptr_sz], "little")
                        grp = int.from_bytes(raw[off + ptr_sz : off + ptr_sz + 2], "little")
                        cores.append((eff_class, grp, mask))
                    off += ptr_sz + 8
            at += step

        classes = {c[0] for c in cores}
        if len(classes) > 1:
            max_cls = max(classes)
            p_ids = []
            e_ids = []
            for eff_cls, grp, mask in cores:
                if grp != 0:
                    continue
                for bit in range(64):
                    if mask & (1 << bit):
                        if eff_cls == max_cls:
                            p_ids.append(bit)
                        else:
                            e_ids.append(bit)
            if p_ids and e_ids:
                result = {
                    "p_threads": sorted(p_ids),
                    "e_threads": sorted(e_ids),
                    "all_threads": sorted(p_ids + e_ids),
                    "is_hybrid": True,
                }
    except Exception:
        pass

    _TOPOLOGY_CACHE = result
    return dict(result)


def compute_worker_affinity_mask(worker_idx, threads_per_worker, mode="p_cores", topology=None):
    """Compute a Windows CPU bitmask for worker_idx (0-based).

    Modes:
    - "auto": None (OS scheduler decides)
    - "p_cores": Pin to P-cores if enough P-threads exist, else allow all
    - "dedicated": Carve non-overlapping slices of threads (P-cores first, then E-cores)
    """
    mode = (mode or "auto").lower()
    if mode in ("auto", "all_turbo"):
        return None
    topo = topology or hybrid_cpu_topology()
    p_ids = topo.get("p_threads") or []
    e_ids = topo.get("e_threads") or []
    ordered = p_ids + e_ids
    if not ordered:
        return None

    if mode == "p_cores":
        pool = p_ids if len(p_ids) >= max(2, int(threads_per_worker)) else ordered
        mask = 0
        for cpu_id in pool:
            if cpu_id < 64:
                mask |= 1 << cpu_id
        return mask or None

    if mode == "dedicated":
        t = max(1, int(threads_per_worker))
        total_cpus = len(ordered)
        start = (int(worker_idx) * t) % total_cpus
        chosen = [ordered[(start + i) % total_cpus] for i in range(min(t, total_cpus))]
        mask = 0
        for cpu_id in chosen:
            if cpu_id < 64:
                mask |= 1 << cpu_id
        return mask or None

    return None


def apply_process_hardware_policy(pid, priority="normal", affinity_mask=None):
    """Apply Windows Process Priority and optional CPU Affinity Mask to a worker PID."""
    if sys.platform != "win32" or not pid:
        return False
    try:
        from ctypes import wintypes

        kernel = ctypes.WinDLL("kernel32", use_last_error=True)
        kernel.OpenProcess.restype = wintypes.HANDLE
        kernel.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
        kernel.SetPriorityClass.restype = wintypes.BOOL
        kernel.SetPriorityClass.argtypes = [wintypes.HANDLE, wintypes.DWORD]
        kernel.SetProcessAffinityMask.restype = wintypes.BOOL
        kernel.SetProcessAffinityMask.argtypes = [wintypes.HANDLE, ctypes.c_size_t]

        prio_map = {
            "above_normal": 0x00008000,  # ABOVE_NORMAL_PRIORITY_CLASS
            "normal": 0x00000020,        # NORMAL_PRIORITY_CLASS
            "below_normal": 0x00004000,  # BELOW_NORMAL_PRIORITY_CLASS
        }
        prio_flag = prio_map.get((priority or "normal").lower(), 0x00000020)
        # PROCESS_SET_INFORMATION (0x0200) | PROCESS_QUERY_LIMITED_INFORMATION (0x1000)
        handle = kernel.OpenProcess(0x0200 | 0x1000, False, int(pid))
        if not handle:
            return False
        try:
            kernel.SetPriorityClass(handle, prio_flag)
            if affinity_mask:
                kernel.SetProcessAffinityMask(handle, ctypes.c_size_t(affinity_mask))
            return True
        finally:
            kernel.CloseHandle(handle)
    except Exception:
        return False


# ----------------------------------------------------------------------
# WDDM Shared GPU Memory Reader (Windows PDH)
# ----------------------------------------------------------------------
def windows_shared_gpu_memory_by_pid():
    """Return {pid: shared_gpu_bytes} from Windows GPU Process Memory counters.
    Detects WDDM VRAM->System RAM paging (thrashing) early.
    """
    if sys.platform != "win32":
        return {}
    try:
        cmd = (
            "(Get-Counter '\\GPU Process Memory(*)\\Shared Usage' -ErrorAction SilentlyContinue).CounterSamples "
            "| Where-Object {$_.CookedValue -gt 0} "
            "| ForEach-Object {\"$($_.InstanceName)|$($_.CookedValue)\"}"
        )
        si = subprocess.STARTUPINFO()
        si.dwFlags |= getattr(subprocess, "STARTF_USESHOWWINDOW", 1)
        out = subprocess.check_output(
            ["powershell", "-NoProfile", "-Command", cmd],
            stderr=subprocess.DEVNULL,
            startupinfo=si,
            timeout=3,
        )
        by_pid = {}
        for line in out.decode("utf-8", errors="replace").splitlines():
            if "|" not in line:
                continue
            inst, val = line.rsplit("|", 1)
            m = re.search(r"pid_(\d+)", inst, re.I)
            if m:
                pid = int(m.group(1))
                by_pid[pid] = by_pid.get(pid, 0) + int(float(val))
        return by_pid
    except Exception:
        return {}


# ----------------------------------------------------------------------
# Hardware-Aware Script Profiler & Smart Auto-Plan
# ----------------------------------------------------------------------
def profile_script_hardware(script_path, n_frames=1, movie=False, free_vram_gb=None, total_vram_gb=None):
    """Analyze a .nk script and current hardware to recommend optimal Workers x Threads x Cache x Chunk."""
    import psutil as _ps

    cpu = os.cpu_count() or 8
    ram_gb = (_ps.virtual_memory().total / (1024 ** 3)) if _ps else 32.0
    topo = hybrid_cpu_topology()
    p_count = len(topo.get("p_threads") or [])

    temporal_nodes = 0
    gpu_nodes = 0
    network_reads = 0
    has_use_gpu = False

    if script_path and os.path.isfile(script_path):
        try:
            txt = Path(script_path).read_text(encoding="utf-8", errors="replace")
            classes = re.findall(r"^([A-Za-z_][A-Za-z0-9_.]*)\s*\{", txt, re.M)
            for cls in classes:
                low = cls.lower()
                if any(k in low for k in TEMPORAL_OFX_KEYWORDS):
                    temporal_nodes += 1
                if any(k in low for k in GPU_NODE_KEYWORDS):
                    gpu_nodes += 1
            if "useGPUIfAvailable" in txt:
                has_use_gpu = True
            for m in re.finditer(r'^\s*file\s+"?([^\r\n"]+)', txt, re.M):
                path_val = m.group(1).strip()
                if path_val.startswith("//") or path_val.startswith("\\\\"):
                    network_reads += 1
        except OSError:
            pass

    if movie or n_frames <= 1:
        return {
            "workers": 1,
            "threads": cpu,
            "ram": max(2, int(ram_gb * 0.65)),
            "chunk": max(1, int(n_frames)),
            "reason": "Movie / single-frame render uses 1 dedicated process",
            "heavy_gpu": gpu_nodes > 0 or has_use_gpu,
            "temporal_ofx": temporal_nodes > 0,
            "network_io": network_reads > 0,
        }

    is_heavy_gpu = temporal_nodes > 0 or gpu_nodes >= 4 or has_use_gpu
    # Base worker ceiling on P-cores + RAM
    max_by_cpu = max(1, (p_count // 3) if (topo.get("is_hybrid") and p_count >= 8) else (cpu // 4))
    max_by_ram = max(1, int(ram_gb * 0.70 // 8))
    workers = min(8, n_frames, max_by_cpu, max_by_ram)

    if temporal_nodes > 0:
        # Temporal OFX (NeatVideo, Kronos, CopyCat) allocate large VRAM windows per worker
        vram_cap_workers = 4
        if free_vram_gb is not None and free_vram_gb > 0:
            # Reserve ~15% VRAM headroom; assume ~2.8 GB per heavy temporal OFX worker
            usable_vram = max(2.0, float(free_vram_gb) * 0.85)
            vram_cap_workers = max(1, min(5, int(usable_vram // 2.5)))
        elif total_vram_gb is not None and total_vram_gb > 0:
            vram_cap_workers = max(1, min(5, int((float(total_vram_gb) * 0.60) // 2.5)))
        workers = max(1, min(workers, vram_cap_workers))
    elif is_heavy_gpu:
        workers = max(1, min(workers, 5))

    threads = max(2, min(12, cpu // workers))
    ram_per_worker = max(4, min(32, int(ram_gb * 0.68 / workers)))

    if temporal_nodes > 0 or network_reads > 0:
        # Larger chunks preserve NeatVideo/Kronos temporal frame cache & reduce UNC I/O seeks
        chunk = max(6, min(12, max(1, n_frames // max(1, workers))))
    else:
        chunk = max(2, min(10, max(1, n_frames // max(1, workers * 3))))

    reasons = []
    if temporal_nodes > 0:
        reasons.append("%d temporal/OFX GPU node(s)" % temporal_nodes)
    elif is_heavy_gpu:
        reasons.append("GPU nodes detected")
    if network_reads > 0:
        reasons.append("%d network UNC path(s)" % network_reads)
    if topo.get("is_hybrid"):
        reasons.append("Hybrid CPU (%dP)" % p_count)

    return {
        "workers": workers,
        "threads": threads,
        "ram": ram_per_worker,
        "chunk": chunk,
        "reason": ", ".join(reasons) if reasons else "Balanced CPU/RAM profile",
        "heavy_gpu": is_heavy_gpu,
        "temporal_ofx": temporal_nodes > 0,
        "network_io": network_reads > 0,
    }


def worker_thread_env(threads):
    """Environment overrides preventing OFX/AI plugins from oversubscribing CPU threads."""
    t = str(max(1, int(threads)))
    return {
        "OMP_NUM_THREADS": t,
        "MKL_NUM_THREADS": t,
        "OPENBLAS_NUM_THREADS": t,
        "TBB_NUM_THREADS": t,
        "NUMEXPR_NUM_THREADS": t,
    }
