# -*- coding: utf-8 -*-
"""Visual QC & Auto-Review MP4 exporter for TRender+.

1. Smart Pixel Anomaly detection: NaN / Inf pixels, unexpected black flash, and
   luminance flicker spikes.
2. Auto MP4 Review generator via FFmpeg with Slate/Burn-in metadata & color space.
"""

import datetime
import os
import re
import shutil
import subprocess
import sys

try:
    import numpy as np
except ImportError:
    np = None


def analyze_frame_array(rgb, prev_luma=None, black_thresh=0.002, flicker_ratio=3.5):
    """Inspect a 2D/3D RGB array for NaN/Inf, black flash, and luminance flicker.
    Returns dict(ok, anomalies, luma, nan_count).
    """
    anomalies = []
    nan_count = 0
    luma = 0.0

    if np is not None and isinstance(rgb, np.ndarray):
        arr = rgb.astype(np.float64, copy=False)
        bad_mask = ~np.isfinite(arr)
        nan_count = int(np.count_nonzero(bad_mask))
        if nan_count > 0:
            anomalies.append("nan_inf")
        finite_vals = arr[~bad_mask]
        if finite_vals.size > 0:
            if arr.ndim == 3 and arr.shape[2] >= 3 and nan_count == 0:
                luma = float(np.mean(0.2126 * arr[..., 0] + 0.7152 * arr[..., 1] + 0.0722 * arr[..., 2]))
            else:
                luma = float(np.mean(finite_vals))
            if arr.dtype == np.uint8 or float(np.max(finite_vals)) > 2.0:
                # Normalize 8-bit/16-bit integer-like ranges roughly to 0..1 for threshold comparison
                scale = 65535.0 if float(np.max(finite_vals)) > 255.0 else 255.0
                luma /= scale
    else:
        # Pure-Python fallback for small/mocked frames
        flat = []
        stack = [rgb]
        while stack:
            cur = stack.pop()
            if isinstance(cur, (list, tuple)):
                stack.extend(cur)
            elif isinstance(cur, (int, float)):
                if cur != cur or cur == float("inf") or cur == float("-inf"):
                    nan_count += 1
                else:
                    flat.append(float(cur))
        if nan_count > 0:
            anomalies.append("nan_inf")
        if flat:
            mx = max(flat)
            scale = 255.0 if mx > 2.0 else 1.0
            luma = (sum(flat) / len(flat)) / scale

    if prev_luma is not None and prev_luma > black_thresh * 10.0 and luma <= black_thresh:
        anomalies.append("black_flash")
    elif prev_luma is not None and prev_luma > 0.01 and luma > 0.0:
        ratio = max(luma / prev_luma, prev_luma / luma)
        if ratio >= float(flicker_ratio):
            anomalies.append("flicker")

    return {
        "ok": len(anomalies) == 0,
        "anomalies": anomalies,
        "luma": luma,
        "nan_count": nan_count,
    }


def find_ffmpeg():
    env_ff = os.environ.get("FFMPEG_EXE", "").strip()
    if env_ff and os.path.isfile(env_ff):
        return env_ff
    found = shutil.which("ffmpeg")
    if found:
        return found
    for cand in (
        r"C:\ffmpeg\bin\ffmpeg.exe",
        r"C:\Program Files\ffmpeg\bin\ffmpeg.exe",
        "/opt/homebrew/bin/ffmpeg",
        "/usr/local/bin/ffmpeg",
        "/usr/bin/ffmpeg",
    ):
        if os.path.isfile(cand):
            return cand
    return ""


def _esc_drawtext(text):
    return str(text or "").replace("\\", "/").replace(":", "\\:").replace("'", "\\'")


def build_burnin_filter(shot="", version="", artist="", fps=24.0, color_space="srgb"):
    parts = []
    cs = (color_space or "srgb").lower()
    if cs == "acescg":
        parts.append("eq=gamma=2.2")
    elif cs == "rec709":
        parts.append("eq=gamma=1.95")

    label = " | ".join(x for x in (shot, version, artist, datetime.date.today().isoformat()) if x)
    if label:
        parts.append(
            "drawtext=text='%s | F %%{frame_num}':fontcolor=white:fontsize=18:"
            "box=1:boxcolor=black@0.55:boxborderw=6:x=16:y=h-th-16"
            % _esc_drawtext(label)
        )
    return ",".join(parts) if parts else "null"


def _to_ffmpeg_pattern(seq_pattern):
    """Convert #### notation to %04d for FFmpeg."""
    p = str(seq_pattern or "").replace("\\", "/")
    m = re.search(r"(#+)", p)
    if m:
        p = p[:m.start()] + ("%%0%dd" % len(m.group(1))) + p[m.end():]
    return p


def export_review_mp4(seq_pattern, first_frame, last_frame, output_mp4, fps=24.0, burn_in=None, ffmpeg_exe=""):
    ff = ffmpeg_exe or find_ffmpeg()
    if not ff:
        return False, "ffmpeg not found"
    bi = burn_in or {}
    vf = build_burnin_filter(
        shot=bi.get("shot", ""),
        version=bi.get("version", ""),
        artist=bi.get("artist", ""),
        fps=fps,
        color_space=bi.get("color_space", "srgb"),
    )
    os.makedirs(os.path.dirname(os.path.abspath(output_mp4)), exist_ok=True)
    cmd = [
        ff, "-y",
        "-framerate", str(fps or 24.0),
        "-start_number", str(int(first_frame)),
        "-i", _to_ffmpeg_pattern(seq_pattern),
        "-frames:v", str(max(1, int(last_frame) - int(first_frame) + 1)),
        "-vf", vf,
        "-c:v", "libx264",
        "-pix_fmt", "yuv420p",
        "-crf", "18",
        output_mp4,
    ]
    kwargs = {}
    if sys.platform == "win32":
        si = subprocess.STARTUPINFO()
        si.dwFlags |= getattr(subprocess, "STARTF_USESHOWWINDOW", 1)
        kwargs["startupinfo"] = si
        kwargs["creationflags"] = getattr(subprocess, "CREATE_NO_WINDOW", 0x08000000)
    try:
        r = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=300, **kwargs)
        if r.returncode == 0 and os.path.isfile(output_mp4):
            return True, output_mp4
        return False, r.stderr.decode("utf-8", errors="replace")[-300:]
    except Exception as exc:
        return False, str(exc)
