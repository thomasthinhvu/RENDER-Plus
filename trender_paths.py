# -*- coding: utf-8 -*-
"""Portable path resolution, Nuke executable discovery, and Python/PySide6 lookup for TRender+.

Everything (settings, logs, lib, live_bridge, presets) lives next to TRender.py when that
folder is writable, making the whole TRender+ folder 100% portable (USB, network share,
any drive). Falls back to ~/.nuke/TRender+ only when the app folder is read-only, or when
running inside the isolated test runner (tests/common.py overrides HOME/USERPROFILE).
"""

import glob
import io
import os
import re
import shutil
import subprocess
import sys

try:
    from pathlib import Path
except ImportError:
    class Path(object):
        """Minimal Python 2.7 Pathlib compatibility layer for Nuke 12."""

        def __init__(self, *parts):
            if not parts:
                self._path = "."
            elif len(parts) == 1:
                self._path = str(parts[0])
            else:
                self._path = os.path.join(*[str(p) for p in parts])

        @classmethod
        def home(cls):
            return cls(os.path.expanduser("~"))

        def __str__(self):
            return self._path

        def __repr__(self):
            return "Path(%r)" % (self._path,)

        def __eq__(self, other):
            return str(self) == str(other)

        def __ne__(self, other):
            return not self.__eq__(other)

        def __hash__(self):
            return hash(self._path)

        def __div__(self, other):
            return Path(os.path.join(self._path, str(other)))

        __truediv__ = __div__

        def resolve(self):
            return Path(os.path.realpath(os.path.abspath(self._path)))

        @property
        def parent(self):
            return Path(os.path.dirname(self._path) or ".")

        @property
        def name(self):
            return os.path.basename(self._path)

        @property
        def stem(self):
            return os.path.splitext(self.name)[0]

        @property
        def suffix(self):
            return os.path.splitext(self.name)[1]

        def exists(self):
            return os.path.exists(self._path)

        def is_file(self):
            return os.path.isfile(self._path)

        def is_dir(self):
            return os.path.isdir(self._path)

        def mkdir(self, parents=False, exist_ok=False):
            if os.path.isdir(self._path):
                if not exist_ok:
                    raise OSError("Directory already exists: %s" % self._path)
                return
            if parents:
                try:
                    os.makedirs(self._path)
                except OSError:
                    if not (exist_ok and os.path.isdir(self._path)):
                        raise
            else:
                try:
                    os.mkdir(self._path)
                except OSError:
                    if not (exist_ok and os.path.isdir(self._path)):
                        raise

        def read_text(self, encoding="utf-8"):
            with io.open(self._path, "r", encoding=encoding) as fh:
                return fh.read()

        def write_text(self, data, encoding="utf-8"):
            with io.open(self._path, "w", encoding=encoding) as fh:
                fh.write(unicode(data) if sys.version_info[0] < 3 and isinstance(data, str) else data)

        def glob(self, pattern):
            return [Path(p) for p in glob.glob(os.path.join(self._path, pattern))]

        def unlink(self):
            os.unlink(self._path)

        def iterdir(self):
            return [Path(os.path.join(self._path, name)) for name in os.listdir(self._path)]

APP_NAME = "TRender+"
APP_ROOT = Path(__file__).resolve().parent

_NUKE_EXE_RE = re.compile(r"^Nuke(\d+)(?:\.(\d+))?(?:v\d+)?(?:\.exe)?$", re.IGNORECASE)


def _is_test_home():
    """True when tests/common.py has redirected HOME/USERPROFILE into tests/_runs/."""
    if os.environ.get("TRENDER_TEST_RUN"):
        return True
    home = str(Path.home()).replace("\\", "/")
    return "/_runs/" in home or "\\_runs\\" in str(Path.home())


def is_writable_dir(path):
    """Return True if `path` (or its nearest existing parent) is writable."""
    probe = Path(path)
    try:
        while not probe.exists():
            parent = probe.parent
            if parent == probe:
                return False
            probe = parent
        if not probe.is_dir():
            return False
        test_file = probe / (".trd_write_%d" % os.getpid())
        test_file.write_text("", encoding="utf-8")
        test_file.unlink()
        return True
    except OSError:
        return False


def base_data_dir():
    """Root directory for TRender+ data (settings, log, lib, live_bridge)."""
    env_dir = os.environ.get("TRENDER_PORTABLE_DIR", "").strip()
    if env_dir:
        return Path(env_dir)
    if _is_test_home():
        return Path.home() / ".nuke" / "TRender"
    if is_writable_dir(APP_ROOT):
        return APP_ROOT
    return Path.home() / ".nuke" / "TRender"


def settings_dir():
    return base_data_dir() / "settings"


def log_dir():
    return base_data_dir() / "log"


def lib_dir():
    return base_data_dir() / "lib"


def live_bridge_dir():
    return base_data_dir() / "live_bridge"


def nuke_user_dir():
    return Path.home() / ".nuke"


def _nuke_version_key(path):
    """Sortable (major, minor, raw_name) tuple for a Nuke executable path."""
    name = os.path.basename(path)
    m = _NUKE_EXE_RE.match(name)
    if not m:
        # Also match names like Nuke16.0v9 or Nuke17.0
        nums = [int(x) for x in re.findall(r"\d+", name)[:3]]
        return tuple(nums + [0] * (3 - len(nums)))
    return (int(m.group(1)), int(m.group(2) or 0), name)


def discover_nuke_executables():
    """Discover installed Nuke executables across Windows, macOS, and Linux, newest first."""
    candidates = []
    if sys.platform == "win32":
        bases = []
        for env_key in ("ProgramFiles", "ProgramW6432"):
            val = os.environ.get(env_key, "").strip()
            if val and val not in bases:
                bases.append(val)
        if r"C:\Program Files" not in bases:
            bases.append(r"C:\Program Files")
        for base in bases:
            candidates.extend(glob.glob(os.path.join(base, "Nuke*", "Nuke*.exe")))
    elif sys.platform == "darwin":
        candidates.extend(glob.glob("/Applications/Nuke*/Nuke*.app/Contents/MacOS/Nuke*"))
    else:
        candidates.extend(glob.glob("/usr/local/Nuke*/Nuke*"))
        candidates.extend(glob.glob("/opt/Nuke*/Nuke*"))

    valid = []
    seen = set()
    for raw in candidates:
        norm = os.path.normpath(raw)
        low_name = os.path.basename(norm).lower()
        if norm in seen or not os.path.isfile(norm):
            continue
        if "crashfeedback" in low_name or "python" in low_name or "uninstall" in low_name:
            continue
        if _NUKE_EXE_RE.match(os.path.basename(norm)):
            seen.add(norm)
            valid.append(norm)

    valid.sort(key=_nuke_version_key, reverse=True)
    return valid


def get_default_nuke_executable(saved_exe=""):
    """Return the best available Nuke executable path."""
    if saved_exe and os.path.isfile(saved_exe) and "crashfeedback" not in os.path.basename(saved_exe).lower():
        return saved_exe
    nuke = sys.modules.get("nuke")
    if nuke is not None:
        try:
            exe = getattr(nuke, "EXE_PATH", "") or nuke.env.get("ExecutablePath", "")
            if exe and os.path.isfile(exe):
                return os.path.abspath(exe)
        except Exception:
            pass
    for env_key in ("NUKE_EXE", "NUKE_EXECUTABLE"):
        val = os.environ.get(env_key, "").strip()
        if val and os.path.isfile(val):
            return os.path.abspath(val)
    found = discover_nuke_executables()
    return found[0] if found else ""


def nuke_python_env(nuke_exe=None):
    """Return (python_exe, env) for Nuke's bundled Python with PySide6 (Nuke 16+), or None."""
    exe = nuke_exe or get_default_nuke_executable()
    if not exe or not os.path.isfile(exe):
        return None
    folder = Path(exe).resolve().parent
    if os.name == "nt":
        pythons = [folder / "python.exe"]
    else:
        pythons = [folder / "python3", folder / "python"] + sorted(folder.glob("python3.*"), reverse=True)
    python_exe = next((p for p in pythons if p.is_file()), None)
    roots = [folder, folder.parent / "Resources", folder.parent / "Frameworks"]
    site = next((r / "pythonextensions" / "site-packages" for r in roots
                 if (r / "pythonextensions" / "site-packages" / "PySide6").is_dir()), None)
    if python_exe is None or site is None:
        return None
    env = dict(os.environ)
    for key in ("PYTHONHOME", "PYTHONSTARTUP", "QML2_IMPORT_PATH", "PYSIDE_DESIGNER_PLUGINS"):
        env.pop(key, None)
    env["PYTHONPATH"] = str(site)
    plugins = next((p for p in (folder / "qtplugins", folder.parent / "PlugIns", folder.parent / "Resources" / "qtplugins")
                    if p.is_dir()), None)
    if plugins:
        env["QT_PLUGIN_PATH"] = str(plugins)
    env["PATH"] = str(folder) + os.pathsep + env.get("PATH", "")
    if sys.platform == "darwin":
        frameworks = str(folder.parent / "Frameworks")
        env["DYLD_FRAMEWORK_PATH"] = os.pathsep.join(p for p in (frameworks, env.get("DYLD_FRAMEWORK_PATH", "")) if p)
        env["DYLD_LIBRARY_PATH"] = os.pathsep.join(p for p in (frameworks, str(folder), env.get("DYLD_LIBRARY_PATH", "")) if p)
    return str(python_exe), env


def _clean_external_env():
    env = dict(os.environ)
    for key in ("PYTHONHOME", "PYTHONPATH", "PYTHONSTARTUP", "QT_PLUGIN_PATH", "QT_QPA_PLATFORM_PLUGIN_PATH",
                "QML2_IMPORT_PATH", "PYSIDE_DESIGNER_PLUGINS"):
        env.pop(key, None)
    return env


def _has_pyside6(python_exe, env):
    try:
        flags = getattr(subprocess, "CREATE_NO_WINDOW", 0) if os.name == "nt" else 0
        r = subprocess.run(
            [python_exe, "-c", "import PySide6.QtWidgets"],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            timeout=15,
            creationflags=flags,
            env=env,
        )
        return r.returncode == 0
    except Exception:
        return False


def find_gui_python(saved_nuke_exe=""):
    """Find a Python executable + env capable of running TRender+ (has PySide6).

    Tries:
    1. TRENDER_PYTHON env var
    2. Bundled Python inside installed Nuke 16+ (zero-setup portable!)
    3. Cached python path in settings/trender_python.txt
    4. System Python installations
    """
    env_py = os.environ.get("TRENDER_PYTHON", "").strip()
    if env_py and os.path.isfile(env_py):
        cenv = _clean_external_env()
        if _has_pyside6(env_py, cenv):
            return env_py, cenv

    nuke_candidates = []
    if saved_nuke_exe:
        nuke_candidates.append(saved_nuke_exe)
    nuke_candidates.extend(discover_nuke_executables())
    seen_nukes = set()
    for nexe in nuke_candidates:
        if not nexe or nexe in seen_nukes:
            continue
        seen_nukes.add(nexe)
        res = nuke_python_env(nexe)
        if res and _has_pyside6(*res):
            return res

    cenv = _clean_external_env()
    cache_file = settings_dir() / "trender_python.txt"
    if cache_file.is_file():
        try:
            cached = cache_file.read_text(encoding="utf-8").strip()
            if cached and os.path.isfile(cached) and _has_pyside6(cached, cenv):
                return cached, cenv
        except OSError:
            pass

    candidates = []
    if os.name == "nt":
        local = os.environ.get("LOCALAPPDATA", "")
        if local:
            candidates.extend(sorted(glob.glob(os.path.join(local, "Programs", "Python", "Python*", "python.exe")), reverse=True))
        candidates.extend(sorted(glob.glob(os.path.join(os.environ.get("ProgramFiles", r"C:\Program Files"), "Python*", "python.exe")), reverse=True))
        names = ("python.exe", "python3.exe")
    else:
        candidates.extend(["/usr/local/bin/python3", "/opt/homebrew/bin/python3", "/usr/bin/python3"])
        names = ("python3", "python")

    for name in names:
        found = shutil.which(name)
        if found and "windowsapps" not in found.lower() and "nuke" not in os.path.basename(found).lower():
            candidates.append(found)

    for py in candidates:
        if py and os.path.isfile(py) and _has_pyside6(py, cenv):
            return py, cenv
    return None


def discover_openrv_executables():
    """Discover installed OpenRV / ShotGrid RV executables across Windows, macOS, and Linux."""
    candidates = []
    for env_key in ("OPENRV_EXE", "RV_EXE"):
        val = os.environ.get(env_key, "").strip()
        if val:
            candidates.append(val)
    rv_home = os.environ.get("RV_HOME", "").strip()
    if rv_home:
        candidates.append(os.path.join(rv_home, "bin", "rv.exe" if sys.platform == "win32" else "rv"))

    if sys.platform == "win32":
        for pattern in (
            r"C:\OpenRV*\bin\rv.exe",
            r"C:\Program Files\OpenRV*\bin\rv.exe",
            r"C:\Program Files\ShotGrid\RV*\bin\rv.exe",
            r"C:\Program Files\Autodesk\RV*\bin\rv.exe",
            r"C:\Program Files\Tweak\RV*\bin\rv.exe",
        ):
            candidates.extend(sorted(glob.glob(pattern), reverse=True))
        for exe_name in ("rv.exe", "openrv.exe"):
            found = shutil.which(exe_name)
            if found:
                candidates.append(found)
    elif sys.platform == "darwin":
        candidates.extend(sorted(glob.glob("/Applications/*RV*.app/Contents/MacOS/RV"), reverse=True))
        for exe_name in ("rv", "openrv"):
            found = shutil.which(exe_name)
            if found:
                candidates.append(found)
    else:
        candidates.extend(sorted(glob.glob("/usr/local/*rv*/bin/rv"), reverse=True))
        candidates.extend(sorted(glob.glob("/opt/*rv*/bin/rv"), reverse=True))
        for exe_name in ("rv", "openrv"):
            found = shutil.which(exe_name)
            if found:
                candidates.append(found)

    valid = []
    seen = set()
    for p in candidates:
        norm = os.path.normpath(p)
        if norm not in seen and os.path.isfile(norm):
            seen.add(norm)
            valid.append(norm)
    return valid


def format_openrv_source(output_pattern, first_frame=None, last_frame=None, is_movie=False):
    """Format an output path pattern for OpenRV (e.g. dir/shot.1-76#.exr or movie.mov)."""
    raw = str(output_pattern or "").replace("\\", "/")
    if not raw or is_movie:
        return raw

    has_range = first_frame is not None and last_frame is not None
    rng = "%d-%d" % (int(first_frame), int(last_frame)) if has_range else ""

    m_pct = re.search(r"%0?(\d*)d", raw)
    if m_pct:
        pad = int(m_pct.group(1) or 4)
        tok = "#" if pad == 4 else ("@" * pad)
        return raw[:m_pct.start()] + rng + tok + raw[m_pct.end():]

    m_hash = re.search(r"(#+)", raw)
    if m_hash:
        hashes = m_hash.group(1)
        tok = "#" if len(hashes) == 4 else ("@" * len(hashes))
        return raw[:m_hash.start()] + rng + tok + raw[m_hash.end():]

    return raw

