# -*- coding: utf-8 -*-
"""Color transform & 1D/3D LUT engine for TRender+ Output & Color preview.

Supports:
- sRGB (standard linear -> sRGB OETF)
- Nuke Default (Rec.709 OETF)
- ACES (ACEScg AP1 -> sRGB/Rec.709 primaries + ACES RRT/ODT filmic tone curve)
- Exposure (EV) in linear space
- .cube (1D and 3D) and .3dl LUT parsing with trilinear interpolation (numpy)
"""

import math
import os
import threading

_LUT_CACHE = {}
_LUT_LOCK = threading.Lock()


def _load_cube(path):
    """Parse a .cube file into dict(size, table_3d or table_1d, domain_min, domain_max)."""
    size_3d = 0
    size_1d = 0
    dmin = [0.0, 0.0, 0.0]
    dmax = [1.0, 1.0, 1.0]
    rows = []

    with open(path, "r", encoding="utf-8", errors="replace") as fh:
        for raw in fh:
            line = raw.split("#", 1)[0].strip()
            if not line:
                continue
            parts = line.split()
            head = parts[0].upper()
            if head == "TITLE":
                continue
            if head == "LUT_3D_SIZE" and len(parts) >= 2:
                size_3d = int(parts[1])
                continue
            if head == "LUT_1D_SIZE" and len(parts) >= 2:
                size_1d = int(parts[1])
                continue
            if head == "DOMAIN_MIN" and len(parts) >= 4:
                dmin = [float(parts[1]), float(parts[2]), float(parts[3])]
                continue
            if head == "DOMAIN_MAX" and len(parts) >= 4:
                dmax = [float(parts[1]), float(parts[2]), float(parts[3])]
                continue
            if len(parts) >= 3:
                try:
                    rows.append((float(parts[0]), float(parts[1]), float(parts[2])))
                except ValueError:
                    continue

    if size_3d > 1 and len(rows) >= size_3d ** 3:
        rows = rows[: size_3d ** 3]
        table = []
        idx = 0
        for _b in range(size_3d):
            plane = []
            for _g in range(size_3d):
                plane.append(rows[idx : idx + size_3d])
                idx += size_3d
            table.append(plane)
        return {"kind": "3d", "size": size_3d, "table": table, "min": dmin, "max": dmax}
    if size_1d > 1 and len(rows) >= size_1d:
        return {"kind": "1d", "size": size_1d, "table": rows[:size_1d], "min": dmin, "max": dmax}
    raise ValueError("Unsupported or incomplete .cube LUT: %s" % os.path.basename(path))


def _load_3dl(path):
    """Parse an Autodesk/Nuke .3dl LUT file into a 3D table."""
    rows = []
    max_val = 4095.0
    with open(path, "r", encoding="utf-8", errors="replace") as fh:
        for raw in fh:
            line = raw.split("#", 1)[0].strip()
            if not line:
                continue
            parts = line.split()
            if len(parts) == 3:
                try:
                    rows.append((float(parts[0]), float(parts[1]), float(parts[2])))
                except ValueError:
                    continue
            elif len(parts) > 3 and all(p.lstrip("-").isdigit() for p in parts):
                # 1D shaper header line
                continue

    if not rows:
        raise ValueError("Empty .3dl LUT: %s" % os.path.basename(path))

    peak = max(max(abs(c) for c in row) for row in rows)
    if peak > 1.5:
        if peak <= 1023.5:
            max_val = 1023.0
        elif peak <= 4095.5:
            max_val = 4095.0
        elif peak <= 65535.5:
            max_val = 65535.0
        else:
            max_val = peak
        rows = [(r / max_val, g / max_val, b / max_val) for r, g, b in rows]

    n = round(len(rows) ** (1.0 / 3.0))
    if n ** 3 != len(rows) or n < 2:
        raise ValueError("Unsupported .3dl cube size (%d entries)" % len(rows))
    # .3dl varies B fastest -> reorder to (B, G, R, 3)
    table = [[[None] * n for _ in range(n)] for _ in range(n)]
    idx = 0
    for r_i in range(n):
        for g_i in range(n):
            for b_i in range(n):
                table[b_i][g_i][r_i] = rows[idx]
                idx += 1
    return {
        "kind": "3d",
        "size": n,
        "table": table,
        "min": [0.0, 0.0, 0.0],
        "max": [1.0, 1.0, 1.0],
    }


def load_lut(path):
    """Load and cache a .cube or .3dl LUT by (path, mtime)."""
    if not path or not os.path.isfile(path):
        return None
    mtime = os.path.getmtime(path)
    key = (os.path.abspath(path), mtime)
    with _LUT_LOCK:
        cached = _LUT_CACHE.get(key)
        if cached is not None:
            return cached
    ext = os.path.splitext(path)[1].lower()
    if ext == ".3dl":
        lut = _load_3dl(path)
    else:
        lut = _load_cube(path)
    with _LUT_LOCK:
        _LUT_CACHE.clear()
        _LUT_CACHE[key] = lut
    return lut


def _apply_lut_array(rgb, lut):
    """Vectorized trilinear (3D) or linear (1D) LUT lookup on float32 (H, W, 3)."""
    import numpy as np
    dmin = np.asarray(lut["min"], dtype=np.float32)
    dmax = np.asarray(lut["max"], dtype=np.float32)
    span = np.maximum(dmax - dmin, 1e-6)
    norm = np.clip((rgb - dmin) / span, 0.0, 1.0)
    n = lut["size"]

    if lut["kind"] == "1d":
        idx_f = norm * (n - 1)
        i0 = np.floor(idx_f).astype(np.int32)
        i1 = np.minimum(i0 + 1, n - 1)
        f = idx_f - i0
        t = np.asarray(lut["table"], dtype=np.float32)
        out = np.empty_like(rgb)
        for ch in range(3):
            out[:, :, ch] = t[i0[:, :, ch], ch] * (1.0 - f[:, :, ch]) + t[i1[:, :, ch], ch] * f[:, :, ch]
        return out

    # 3D table indexed as [b, g, r]
    scaled = norm * (n - 1)
    r = scaled[:, :, 0]
    g = scaled[:, :, 1]
    b = scaled[:, :, 2]

    r0 = np.floor(r).astype(np.int32)
    g0 = np.floor(g).astype(np.int32)
    b0 = np.floor(b).astype(np.int32)
    r1 = np.minimum(r0 + 1, n - 1)
    g1 = np.minimum(g0 + 1, n - 1)
    b1 = np.minimum(b0 + 1, n - 1)

    fr = (r - r0)[:, :, None]
    fg = (g - g0)[:, :, None]
    fb = (b - b0)[:, :, None]

    t = np.asarray(lut["table"], dtype=np.float32)
    c000 = t[b0, g0, r0]
    c001 = t[b0, g0, r1]
    c010 = t[b0, g1, r0]
    c011 = t[b0, g1, r1]
    c100 = t[b1, g0, r0]
    c101 = t[b1, g0, r1]
    c110 = t[b1, g1, r0]
    c111 = t[b1, g1, r1]

    c00 = c000 * (1.0 - fr) + c001 * fr
    c01 = c010 * (1.0 - fr) + c011 * fr
    c10 = c100 * (1.0 - fr) + c101 * fr
    c11 = c110 * (1.0 - fr) + c111 * fr

    c0 = c00 * (1.0 - fg) + c01 * fg
    c1 = c10 * (1.0 - fg) + c11 * fg
    return c0 * (1.0 - fb) + c1 * fb


def linear_to_display(rgb, color_space="srgb"):
    """Convert linear float32 RGB (H, W, 3) to display-referred [0..1] RGB."""
    import numpy as np
    mode = (color_space or "srgb").lower()
    if mode == "rec709":
        # Nuke default Rec.709 OETF
        x = np.clip(rgb, 0.0, 1.0)
        return np.where(x < 0.018, x * 4.5, 1.099 * np.power(np.maximum(x, 0.018), 0.45) - 0.099)

    if mode == "aces":
        # ACEScg (AP1) -> sRGB/Rec.709 primaries matrix
        mat = np.asarray([
            [1.70505099, -0.62179212, -0.08325887],
            [-0.13025642, 1.14080474, -0.01054832],
            [-0.02400336, -0.12896898, 1.15297233],
        ], dtype=np.float32)
        ap_to_709 = np.maximum(np.tensordot(np.maximum(rgb, 0.0), mat.T, axes=1), 0.0)
        # ACES filmic RRT+ODT approximation (Narkowicz)
        a = 2.51
        b = 0.03
        c = 2.43
        d = 0.59
        e = 0.14
        x = np.clip((ap_to_709 * (a * ap_to_709 + b)) / (ap_to_709 * (c * ap_to_709 + d) + e), 0.0, 1.0)
        return np.where(x <= 0.0031308, x * 12.92, 1.055 * np.power(np.maximum(x, 0.0031308), 1.0 / 2.4) - 0.055)

    # Default sRGB OETF
    x = np.clip(rgb, 0.0, 1.0)
    return np.where(x <= 0.0031308, x * 12.92, 1.055 * np.power(np.maximum(x, 0.0031308), 1.0 / 2.4) - 0.055)


def apply_color_pipeline(rgb, color_cfg=None, is_linear=True):
    """Apply exposure, display transform (srgb / rec709 / aces), and optional LUT to float32 RGB."""
    import numpy as np
    cfg = color_cfg or {}
    out = np.nan_to_num(rgb, nan=0.0, posinf=65504.0 if is_linear else 1.0, neginf=0.0).astype(np.float32)

    if cfg.get("bypass"):
        if is_linear:
            return np.clip(linear_to_display(out, "srgb"), 0.0, 1.0)
        return np.clip(out, 0.0, 1.0)

    exposure = float(cfg.get("exposure", 0.0) or 0.0)
    if abs(exposure) > 1e-4:
        out = out * float(math.pow(2.0, exposure))

    lut_enabled = bool(cfg.get("lut_enabled", False))
    lut_path = str(cfg.get("lut_path", "") or "").strip()
    lut_order = str(cfg.get("lut_order", "after") or "after").lower()
    lut_strength = max(0.0, min(1.0, float(cfg.get("lut_strength", 1.0))))
    lut = None
    if lut_enabled and lut_path and os.path.isfile(lut_path):
        try:
            lut = load_lut(lut_path)
        except Exception:
            lut = None

    if lut is not None and lut_order == "before":
        looked = _apply_lut_array(out, lut)
        out = out * (1.0 - lut_strength) + looked * lut_strength

    if is_linear:
        out = linear_to_display(out, cfg.get("color_space", "srgb"))

    if lut is not None and lut_order != "before":
        looked = _apply_lut_array(out, lut)
        out = out * (1.0 - lut_strength) + looked * lut_strength

    return np.clip(out, 0.0, 1.0)


def _srgb_to_linear_scalar(u):
    if u <= 0.04045:
        return u / 12.92
    return math.pow((u + 0.055) / 1.055, 2.4)


def _linear_to_display_scalar(x, cs):
    x = max(0.0, x)
    if cs in ("aces", "acescg", "aces_srgb"):
        # ACES RRT/ODT-style curve + sRGB EOTF
        x = (x * (2.51 * x + 0.03)) / (x * (2.43 * x + 0.59) + 0.14)
        x = max(0.0, min(1.0, x))
        return x * 12.92 if x <= 0.0031308 else 1.055 * math.pow(x, 1.0 / 2.4) - 0.055
    if cs in ("rec709", "nuke", "nuke_default"):
        x = min(1.0, x)
        return x * 4.5 if x < 0.018 else 1.099 * math.pow(x, 0.45) - 0.099
    x = min(1.0, x)
    return x * 12.92 if x <= 0.0031308 else 1.055 * math.pow(x, 1.0 / 2.4) - 0.055


def _sample_3d_lut_scalar(r, g, b, lut):
    kind = lut.get("kind", "3d")
    if kind == "1d":
        table = lut["table"]
        n = len(table) - 1
        out = []
        for ch, val in enumerate((r, g, b)):
            t = max(0.0, min(1.0, val)) * n
            i0 = int(t)
            i1 = min(n, i0 + 1)
            f = t - i0
            out.append(table[i0][ch] * (1.0 - f) + table[i1][ch] * f)
        return out[0], out[1], out[2]
    size = lut["size"]
    table = lut["table"]
    dmin = lut.get("min", [0.0, 0.0, 0.0])
    dmax = lut.get("max", [1.0, 1.0, 1.0])
    n = size - 1
    rx = max(0.0, min(1.0, (r - dmin[0]) / max(1e-6, dmax[0] - dmin[0]))) * n
    gx = max(0.0, min(1.0, (g - dmin[1]) / max(1e-6, dmax[1] - dmin[1]))) * n
    bx = max(0.0, min(1.0, (b - dmin[2]) / max(1e-6, dmax[2] - dmin[2]))) * n
    r0, g0, b0 = int(rx), int(gx), int(bx)
    r1, g1, b1 = min(n, r0 + 1), min(n, g0 + 1), min(n, b0 + 1)
    fr, fg, fb = rx - r0, gx - g0, bx - b0

    def _at(ri, gi, bi):
        return table[bi][gi][ri]

    c000 = _at(r0, g0, b0)
    c100 = _at(r1, g0, b0)
    c010 = _at(r0, g1, b0)
    c110 = _at(r1, g1, b0)
    c001 = _at(r0, g0, b1)
    c101 = _at(r1, g0, b1)
    c011 = _at(r0, g1, b1)
    c111 = _at(r1, g1, b1)
    res = [0.0, 0.0, 0.0]
    for ch in (0, 1, 2):
        c00 = c000[ch] * (1.0 - fr) + c100[ch] * fr
        c10 = c010[ch] * (1.0 - fr) + c110[ch] * fr
        c01 = c001[ch] * (1.0 - fr) + c101[ch] * fr
        c11 = c011[ch] * (1.0 - fr) + c111[ch] * fr
        c0 = c00 * (1.0 - fg) + c10 * fg
        c1 = c01 * (1.0 - fg) + c11 * fg
        res[ch] = c0 * (1.0 - fb) + c1 * fb
    return res[0], res[1], res[2]


def _apply_qimage_pure(img, cfg):
    """Pure-Python QImage Color Space + Exposure + LUT transform (used when numpy is unavailable)."""
    from PySide6 import QtGui
    w, h = img.width(), img.height()
    bpl = img.bytesPerLine()
    raw = bytearray(img.constBits()[: h * bpl])
    cs = str(cfg.get("color_space", "srgb") or "srgb").lower()
    exposure = float(cfg.get("exposure", 0.0) or 0.0)
    exp_mul = math.pow(2.0, exposure) if abs(exposure) > 1e-4 else 1.0
    lut_enabled = bool(cfg.get("lut_enabled", False))
    lut_path = str(cfg.get("lut_path", "") or "").strip()
    lut_order = str(cfg.get("lut_order", "after") or "after").lower()
    lut_strength = max(0.0, min(1.0, float(cfg.get("lut_strength", 1.0))))
    lut = None
    if lut_enabled and lut_path and os.path.isfile(lut_path):
        try:
            lut = load_lut(lut_path)
        except Exception:
            lut = None

    if lut is None:
        # Fast 256-entry 1D LUT over bytes
        lut1d = bytearray(256)
        for i in range(256):
            lin = _srgb_to_linear_scalar(i / 255.0) * exp_mul
            disp = _linear_to_display_scalar(lin, cs)
            lut1d[i] = max(0, min(255, int(disp * 255.0 + 0.5)))
        for y in range(h):
            row_off = y * bpl
            for idx in range(row_off, row_off + w * 3):
                raw[idx] = lut1d[raw[idx]]
        return QtGui.QImage(bytes(raw), w, h, bpl, QtGui.QImage.Format_RGB888).copy()

    lin_tbl = [_srgb_to_linear_scalar(i / 255.0) * exp_mul for i in range(256)]
    for y in range(h):
        row_off = y * bpl
        for x in range(w):
            idx = row_off + x * 3
            r, g, b = lin_tbl[raw[idx]], lin_tbl[raw[idx + 1]], lin_tbl[raw[idx + 2]]
            if lut_order == "before":
                lr, lg, lb = _sample_3d_lut_scalar(r, g, b, lut)
                r = r * (1.0 - lut_strength) + lr * lut_strength
                g = g * (1.0 - lut_strength) + lg * lut_strength
                b = b * (1.0 - lut_strength) + lb * lut_strength
            r = _linear_to_display_scalar(r, cs)
            g = _linear_to_display_scalar(g, cs)
            b = _linear_to_display_scalar(b, cs)
            if lut_order != "before":
                lr, lg, lb = _sample_3d_lut_scalar(r, g, b, lut)
                r = r * (1.0 - lut_strength) + lr * lut_strength
                g = g * (1.0 - lut_strength) + lg * lut_strength
                b = b * (1.0 - lut_strength) + lb * lut_strength
            raw[idx] = max(0, min(255, int(r * 255.0 + 0.5)))
            raw[idx + 1] = max(0, min(255, int(g * 255.0 + 0.5)))
            raw[idx + 2] = max(0, min(255, int(b * 255.0 + 0.5)))
    return QtGui.QImage(bytes(raw), w, h, bpl, QtGui.QImage.Format_RGB888).copy()


def apply_lut_to_qimage(qimage, color_cfg=None):
    """Apply Color Space (sRGB / Rec.709 / ACES), Exposure, and LUT to a QImage (works with or without numpy)."""
    cfg = color_cfg or {}
    if cfg.get("bypass"):
        return qimage
    cs = str(cfg.get("color_space", "srgb") or "srgb").lower()
    has_cs = cs not in ("srgb", "")
    has_exp = abs(float(cfg.get("exposure", 0.0) or 0.0)) > 1e-4
    has_lut = bool(cfg.get("lut_enabled")) and bool(cfg.get("lut_path")) and os.path.isfile(str(cfg.get("lut_path")))
    if not has_cs and not has_exp and not has_lut:
        return qimage
    try:
        from PySide6 import QtGui
    except ImportError:
        return qimage

    img = qimage.convertToFormat(QtGui.QImage.Format_RGB888)
    try:
        import numpy as np
    except ImportError:
        return _apply_qimage_pure(img, cfg)

    w, h = img.width(), img.height()
    bpl = img.bytesPerLine()
    ptr = img.constBits()
    arr = np.frombuffer(ptr, dtype=np.uint8, count=h * bpl).reshape((h, bpl))[:, : w * 3].reshape((h, w, 3))
    srgb = arr.astype(np.float32) / 255.0
    lin = np.where(srgb <= 0.04045, srgb / 12.92, np.power(np.maximum(srgb + 0.055, 0.0) / 1.055, 2.4))
    out = apply_color_pipeline(lin, cfg, is_linear=True)
    rgb = np.ascontiguousarray((out * 255.0 + 0.5).astype(np.uint8))
    return QtGui.QImage(rgb.tobytes(), w, h, 3 * w, QtGui.QImage.Format_RGB888).copy()


def color_cache_key(color_cfg):
    """Stable hashable cache key representing active Color tab settings."""
    cfg = color_cfg or {}
    if cfg.get("bypass"):
        return ("bypass",)
    lp = str(cfg.get("lut_path", "") or "").strip()
    lm = os.path.getmtime(lp) if (lp and os.path.isfile(lp)) else 0.0
    return (
        str(cfg.get("color_space", "srgb")),
        round(float(cfg.get("exposure", 0.0) or 0.0), 3),
        bool(cfg.get("lut_enabled", False)),
        lp,
        lm,
        round(float(cfg.get("lut_strength", 1.0)), 3),
        str(cfg.get("lut_order", "after")),
    )
