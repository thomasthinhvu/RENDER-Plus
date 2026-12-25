#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""Portable standalone launcher for RENDER+.

Can be invoked with any Python (3.x): if the current interpreter lacks PySide6,
it automatically locates Nuke's bundled Python (Nuke 16+) or a system Python
that has PySide6 and re-launches TRender.py cleanly.
"""

import os
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
if str(HERE) not in sys.path:
    sys.path.insert(0, str(HERE))

import trender_paths


def _has_pyside6_here():
    try:
        import PySide6.QtWidgets  # noqa: F401
        return True
    except ImportError:
        return False


def main():
    app_script = str(HERE / "TRender.py")
    if _has_pyside6_here():
        import TRender
        TRender.main()
        return 0

    found = trender_paths.find_gui_python()
    if not found:
        sys.stderr.write(
            "RENDER+ could not find a Python with PySide6.\n"
            "Install Nuke 16+ or run:  python -m pip install PySide6 psutil\n"
            "Or set TRENDER_PYTHON to a Python executable that has PySide6.\n"
        )
        return 1

    py_exe, env = found
    cmd = [py_exe, app_script] + sys.argv[1:]
    return subprocess.call(cmd, cwd=str(HERE), env=env)


if __name__ == "__main__":
    sys.exit(main())
