# -*- coding: utf-8 -*-
"""SQLite Render History & Auto-Tuning Analytics for TRender+."""

import os
import sqlite3
import time

import trender_paths


def default_db_path():
    return str(trender_paths.settings_dir() / "render_history.db")


def _connect(db_path=None):
    path = db_path or default_db_path()
    os.makedirs(os.path.dirname(os.path.abspath(path)), exist_ok=True)
    conn = sqlite3.connect(path, timeout=5.0)
    conn.execute(
        """CREATE TABLE IF NOT EXISTS render_runs (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            ts REAL NOT NULL,
            script_name TEXT,
            heavy_nodes TEXT,
            workers INTEGER,
            threads INTEGER,
            ram_gb INTEGER,
            chunk_size INTEGER,
            frames_count INTEGER,
            elapsed_sec REAL,
            frames_per_min REAL,
            peak_vram_mb REAL
        )"""
    )
    return conn


def record_render_run(script_name, heavy_nodes, workers, threads, ram_gb, chunk_size, frames_count, elapsed_sec, peak_vram_mb=0.0, db_path=None):
    if not frames_count or elapsed_sec <= 0:
        return False
    fpm = (float(frames_count) / float(elapsed_sec)) * 60.0
    sig = ",".join(sorted(str(x) for x in (heavy_nodes or [])))
    conn = _connect(db_path)
    try:
        conn.execute(
            "INSERT INTO render_runs (ts, script_name, heavy_nodes, workers, threads, ram_gb, chunk_size, frames_count, elapsed_sec, frames_per_min, peak_vram_mb) "
            "VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            (time.time(), str(script_name or ""), sig, int(workers), int(threads), int(ram_gb), int(chunk_size), int(frames_count), float(elapsed_sec), fpm, float(peak_vram_mb or 0.0)),
        )
        conn.commit()
        return True
    finally:
        conn.close()


def recommend_from_history(heavy_nodes=None, db_path=None):
    """Return the fastest previously measured (workers, threads, ram_gb, chunk_size, avg_fpm) for matching node profile."""
    sig = ",".join(sorted(str(x) for x in (heavy_nodes or [])))
    conn = _connect(db_path)
    try:
        cur = conn.execute(
            "SELECT workers, threads, ram_gb, chunk_size, AVG(frames_per_min) as avg_fpm, COUNT(*) as n "
            "FROM render_runs WHERE heavy_nodes = ? "
            "GROUP BY workers, threads, ram_gb, chunk_size "
            "ORDER BY avg_fpm DESC LIMIT 1",
            (sig,),
        )
        row = cur.fetchone()
        if not row:
            return None
        return {
            "workers": int(row[0]),
            "threads": int(row[1]),
            "ram": int(row[2]),
            "chunk": int(row[3]),
            "avg_fpm": float(row[4]),
            "samples": int(row[5]),
        }
    finally:
        conn.close()


def recent_runs(limit=20, db_path=None):
    conn = _connect(db_path)
    try:
        cur = conn.execute(
            "SELECT ts, script_name, heavy_nodes, workers, threads, ram_gb, frames_count, elapsed_sec, frames_per_min "
            "FROM render_runs ORDER BY id DESC LIMIT ?",
            (int(limit),),
        )
        return [
            {
                "ts": r[0], "script": r[1], "heavy_nodes": r[2], "workers": r[3],
                "threads": r[4], "ram_gb": r[5], "frames": r[6], "elapsed": r[7], "fpm": r[8],
            }
            for r in cur.fetchall()
        ]
    finally:
        conn.close()
