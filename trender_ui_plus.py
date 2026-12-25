# -*- coding: utf-8 -*-
"""Additional UI dialogs for RENDER+: WritePickerDialog, LiveNukeSessionDialog, RenderFinishedPopup."""

import datetime
import os
import subprocess
import sys
import threading
import time
from pathlib import Path
from PySide6 import QtCore, QtGui, QtWidgets

import trender_api
import trender_batch_scan
import trender_kitsu
import trender_live_nuke
import trender_nk_parser
import trender_paths
import trender_preflight


class LiveNukeSessionDialog(QtWidgets.QDialog):
    """Choose which running Nuke GUI session to pull from."""

    def __init__(self, sessions, parent=None):
        super().__init__(parent)
        self.setWindowTitle("Select Live Nuke Session — RENDER+")
        self.setMinimumWidth(540)
        self.selected_session = None

        lay = QtWidgets.QVBoxLayout(self)
        lay.addWidget(QtWidgets.QLabel("Multiple Nuke GUI sessions detected. Select one:"))

        self.list_w = QtWidgets.QListWidget()
        for sess in sessions:
            tier = "Live Bridge" if sess.get("source") == "bridge" else "OS Detect"
            script = sess.get("script_path") or "(Unsaved script)"
            mod = " [Modified]" if sess.get("modified") else ""
            ver = sess.get("nuke_version") or "Nuke"
            text = "[%s] PID %s | %s — %s%s" % (tier, sess.get("pid"), ver, os.path.basename(script), mod)
            item = QtWidgets.QListWidgetItem(text)
            item.setToolTip(script)
            item.setData(QtCore.Qt.UserRole, sess)
            self.list_w.addItem(item)
        if self.list_w.count():
            self.list_w.setCurrentRow(0)
        self.list_w.itemDoubleClicked.connect(lambda _it: self.accept())
        lay.addWidget(self.list_w)

        btns = QtWidgets.QDialogButtonBox(QtWidgets.QDialogButtonBox.Ok | QtWidgets.QDialogButtonBox.Cancel)
        btns.accepted.connect(self.accept)
        btns.rejected.connect(self.reject)
        lay.addWidget(btns)

    def accept(self):
        cur = self.list_w.currentItem()
        self.selected_session = cur.data(QtCore.Qt.UserRole) if cur else None
        super().accept()


class WritePickerDialog(QtWidgets.QDialog):
    """Select Write nodes, frame range, step, presets, and flags for a .nk script or Live Nuke payload."""

    def __init__(self, payload, settings, session=None, parent=None):
        super().__init__(parent)
        self.payload = payload
        self.settings = settings
        self.session = session
        self.start_now = True
        self.created_job_paths = []
        self._fixed_write_overrides = {}

        self.setWindowTitle("Add Render — RENDER+")
        self.setMinimumSize(680, 520)
        self._build()

    def _build(self):
        lay = QtWidgets.QVBoxLayout(self)
        lay.setSpacing(10)

        source = self.payload.get("source", "file")
        if source == "bridge":
            badge = "Live Bridge"
        elif self.payload.get("used_autosave"):
            badge = "OS Detect (Autosave)"
        elif source == "os":
            badge = "OS Detect"
        else:
            badge = ".nk File"
        script_path = self.payload.get("script_path") or "(Unsaved script)"
        mod = " [Modified]" if self.payload.get("modified") else ""
        head = QtWidgets.QLabel("<b>[%s]</b> %s%s" % (badge, script_path, mod))
        head.setWordWrap(True)
        lay.addWidget(head)

        # Presets row
        prow = QtWidgets.QHBoxLayout()
        prow.addWidget(QtWidgets.QLabel("Preset:"))
        self.c_preset = QtWidgets.QComboBox()
        self._reload_presets()
        prow.addWidget(self.c_preset, 1)
        b_load = QtWidgets.QPushButton("Load")
        b_save = QtWidgets.QPushButton("Save As…")
        b_del = QtWidgets.QPushButton("Delete")
        b_load.clicked.connect(self._on_load_preset)
        b_save.clicked.connect(self._on_save_preset)
        b_del.clicked.connect(self._on_delete_preset)
        for b in (b_load, b_save, b_del):
            prow.addWidget(b)
        lay.addLayout(prow)

        # Write nodes table
        wbar = QtWidgets.QHBoxLayout()
        wbar.addWidget(QtWidgets.QLabel("Write nodes:"))
        wbar.addStretch(1)
        b_all = QtWidgets.QPushButton("Select All")
        b_none = QtWidgets.QPushButton("Select None")
        b_all.clicked.connect(lambda: self._check_all(True))
        b_none.clicked.connect(lambda: self._check_all(False))
        wbar.addWidget(b_all)
        wbar.addWidget(b_none)
        lay.addLayout(wbar)

        self.table = QtWidgets.QTableWidget(0, 4)
        self.table.setHorizontalHeaderLabels(["Node", "Type", "Range", "Output File"])
        self.table.verticalHeader().hide()
        self.table.setSelectionBehavior(QtWidgets.QAbstractItemView.SelectRows)
        self.table.setEditTriggers(QtWidgets.QAbstractItemView.NoEditTriggers)
        self.table.horizontalHeader().setStretchLastSection(True)
        selected_set = set(self.payload.get("selected_writes") or [])
        writes = self.payload.get("write_nodes") or []
        for idx, w in enumerate(writes):
            self.table.insertRow(idx)
            chk = QtWidgets.QTableWidgetItem(w.get("name", ""))
            chk.setFlags(QtCore.Qt.ItemIsUserCheckable | QtCore.Qt.ItemIsEnabled | QtCore.Qt.ItemIsSelectable)
            checked = (w.get("name") in selected_set) if selected_set else True
            chk.setCheckState(QtCore.Qt.Checked if checked else QtCore.Qt.Unchecked)
            chk.setData(QtCore.Qt.UserRole, w)
            self.table.setItem(idx, 0, chk)
            self.table.setItem(idx, 1, QtWidgets.QTableWidgetItem(w.get("class", "Write")))
            self.table.setItem(idx, 2, QtWidgets.QTableWidgetItem("%s-%s" % (w.get("first", ""), w.get("last", ""))))
            self.table.setItem(idx, 3, QtWidgets.QTableWidgetItem(w.get("output") or w.get("file") or ""))
        self.table.resizeColumnsToContents()

        self._mismatches = trender_preflight.check_output_mismatches(self.payload.get("script_path") or "", writes)
        self.mismatch_bar = QtWidgets.QFrame()
        self.mismatch_bar.setStyleSheet("QFrame { background: #3b1c1c; border: 1px solid #c94a4a; border-radius: 4px; }")
        m_lay = QtWidgets.QHBoxLayout(self.mismatch_bar)
        m_lay.setContentsMargins(8, 5, 8, 5)
        self.l_mismatch = QtWidgets.QLabel(
            "⚠ " + (self._mismatches[0]["message"] if self._mismatches else "")
        )
        self.l_mismatch.setStyleSheet("color: #ffb3b3; border: none;")
        self.l_mismatch.setWordWrap(True)
        self.b_autofix_writes = QtWidgets.QPushButton("Auto-Fix Path")
        self.b_autofix_writes.setStyleSheet("font-weight: bold; background: #e8922f; color: #111111; padding: 4px 10px;")
        self.b_autofix_writes.clicked.connect(self._on_autofix_writes)
        m_lay.addWidget(self.l_mismatch, 1)
        m_lay.addWidget(self.b_autofix_writes)
        self.mismatch_bar.setVisible(bool(self._mismatches))
        lay.addWidget(self.mismatch_bar)
        lay.addWidget(self.table, 1)

        # Frame range + Step
        rrow = QtWidgets.QHBoxLayout()
        rrow.addWidget(QtWidgets.QLabel("Frame range:"))
        f1 = self.payload.get("first_frame", 1)
        f2 = self.payload.get("last_frame", 100)
        self.e_range = QtWidgets.QLineEdit("%s-%s" % (f1, f2))
        self.e_range.setPlaceholderText("e.g. 1001-1100 or leave empty for per-Write range")
        rrow.addWidget(self.e_range, 1)
        rrow.addWidget(QtWidgets.QLabel("Step:"))
        self.s_step = QtWidgets.QSpinBox()
        self.s_step.setRange(1, 100)
        self.s_step.setValue(1)
        rrow.addWidget(self.s_step)
        lay.addLayout(rrow)

        # Flags grid
        fbox = QtWidgets.QGroupBox("Render Flags")
        flay = QtWidgets.QGridLayout(fbox)
        self.chk_nukex = QtWidgets.QCheckBox("Use NukeX (--nukex)")
        self.chk_nukex.setChecked(bool(self.settings.get("use_nukex", False)))
        self.chk_proxy = QtWidgets.QCheckBox("Proxy Mode (-p)")
        self.chk_proxy.setToolTip("Off = Render Full resolution (forces Root.proxy = False even if saved with Proxy on). On = Render Proxy.")
        self.chk_proxy.setChecked(bool(self.settings.get("proxy_mode", False)))
        self.chk_gpu = QtWidgets.QCheckBox("Use GPU (--gpu)")
        self.chk_gpu.setChecked(bool(self.settings.get("use_gpu", True)))
        self.chk_local_cache = QtWidgets.QCheckBox("Use Local File Cache (--use-local-file-cache)")
        self.chk_local_cache.setChecked(bool(self.settings.get("use_local_file_cache", True)))
        self.chk_localize = QtWidgets.QCheckBox("Auto-Update Localization")
        self.chk_localize.setChecked(bool(self.settings.get("auto_update_localization", False)))
        self.chk_slate = QtWidgets.QCheckBox("Slate frame (render 1 frame before start)")
        self.chk_slate.setChecked(False)
        flay.addWidget(self.chk_nukex, 0, 0)
        flay.addWidget(self.chk_proxy, 0, 1)
        flay.addWidget(self.chk_gpu, 1, 0)
        flay.addWidget(self.chk_local_cache, 1, 1)
        flay.addWidget(self.chk_localize, 2, 0)
        flay.addWidget(self.chk_slate, 2, 1)
        lay.addWidget(fbox)

        # Buttons
        brow = QtWidgets.QHBoxLayout()
        brow.addStretch(1)
        b_cancel = QtWidgets.QPushButton("Cancel")
        b_queue = QtWidgets.QPushButton("Add to Queue")
        b_render = QtWidgets.QPushButton("Render Now")
        b_render.setObjectName("primary")
        b_render.setDefault(True)
        b_cancel.clicked.connect(self.reject)
        b_queue.clicked.connect(lambda: self._submit(start_now=False))
        b_render.clicked.connect(lambda: self._submit(start_now=True))
        brow.addWidget(b_cancel)
        brow.addWidget(b_queue)
        brow.addWidget(b_render)
        lay.addLayout(brow)

    def _reload_presets(self):
        self.c_preset.clear()
        for name in sorted(trender_api.load_presets().keys()):
            self.c_preset.addItem(name)

    def _on_load_preset(self):
        name = self.c_preset.currentText()
        preset = trender_api.load_presets().get(name)
        if not preset:
            return
        self.chk_nukex.setChecked(bool(preset.get("use_nukex", False)))
        self.chk_proxy.setChecked(bool(preset.get("proxy_mode", False)))
        self.chk_gpu.setChecked(bool(preset.get("use_gpu", True)))
        self.chk_local_cache.setChecked(bool(preset.get("use_local_file_cache", True)))
        self.chk_localize.setChecked(bool(preset.get("auto_update_localization", False)))
        self.chk_slate.setChecked(bool(preset.get("slate", True)))
        self.s_step.setValue(max(1, int(preset.get("frame_step", 1))))

    def _on_save_preset(self):
        name, ok = QtWidgets.QInputDialog.getText(self, "Save Preset", "Preset name:")
        if not ok or not name.strip():
            return
        trender_api.save_preset(name.strip(), {
            "use_nukex": self.chk_nukex.isChecked(),
            "proxy_mode": self.chk_proxy.isChecked(),
            "use_gpu": self.chk_gpu.isChecked(),
            "use_local_file_cache": self.chk_local_cache.isChecked(),
            "auto_update_localization": self.chk_localize.isChecked(),
            "slate": self.chk_slate.isChecked(),
            "frame_step": self.s_step.value(),
        })
        self._reload_presets()
        idx = self.c_preset.findText(name.strip())
        if idx >= 0:
            self.c_preset.setCurrentIndex(idx)

    def _on_delete_preset(self):
        name = self.c_preset.currentText()
        if not name:
            return
        trender_api.delete_preset(name)
        self._reload_presets()

    def _check_all(self, on):
        state = QtCore.Qt.Checked if on else QtCore.Qt.Unchecked
        for r in range(self.table.rowCount()):
            self.table.item(r, 0).setCheckState(state)

    def _on_autofix_writes(self):
        by_write = {mm["write_name"]: mm["suggested_path"] for mm in (self._mismatches or []) if mm.get("suggested_path")}
        fixed = 0
        for r in range(self.table.rowCount()):
            it = self.table.item(r, 0)
            w = it.data(QtCore.Qt.UserRole)
            w_name = (w or {}).get("name") or ""
            if w_name in by_write:
                new_pat = by_write[w_name]
                w["output"] = new_pat
                w["file"] = new_pat
                self._fixed_write_overrides[w_name] = new_pat
                self.table.item(r, 3).setText(new_pat)
                fixed += 1
        if fixed:
            self.mismatch_bar.setVisible(False)

    def _submit(self, start_now):
        selected = []
        for r in range(self.table.rowCount()):
            it = self.table.item(r, 0)
            if it.checkState() == QtCore.Qt.Checked:
                selected.append(it.data(QtCore.Qt.UserRole))
        if not selected:
            QtWidgets.QMessageBox.warning(self, "RENDER+", "Select at least one Write node.")
            return

        script_path = self.payload.get("script_path") or ""
        snapshot_src = self.payload.get("snapshot_source") or ""
        bridge_snap = None
        if not script_path and self.session and self.session.get("source") == "bridge":
            tmp_dir = trender_paths.log_dir() / "_unsaved"
            tmp_dir.mkdir(parents=True, exist_ok=True)
            bridge_snap = str(tmp_dir / ("unsaved_pid_%s.nk" % self.session.get("pid", "0")))
            if trender_live_nuke.request_bridge_snapshot(self.session, bridge_snap):
                script_path = bridge_snap
                snapshot_src = bridge_snap
        elif self.session and self.session.get("source") == "bridge" and self.payload.get("modified"):
            tmp_dir = trender_paths.log_dir() / "_unsaved"
            tmp_dir.mkdir(parents=True, exist_ok=True)
            bridge_snap = str(tmp_dir / ("live_pid_%s.nk" % self.session.get("pid", "0")))
            if trender_live_nuke.request_bridge_snapshot(self.session, bridge_snap):
                snapshot_src = bridge_snap

        if not script_path or not os.path.isfile(script_path):
            QtWidgets.QMessageBox.warning(self, "RENDER+", "Please save the Nuke script before submitting.")
            return

        range_str = self.e_range.text().strip()
        custom_f1, custom_f2 = None, None
        if "-" in range_str and "," not in range_str:
            parts = range_str.split("-", 1)
            try:
                custom_f1, custom_f2 = int(parts[0].strip()), int(parts[1].strip())
            except ValueError:
                pass

        extra = {
            "use_nukex": self.chk_nukex.isChecked(),
            "proxy_mode": self.chk_proxy.isChecked(),
            "use_gpu": self.chk_gpu.isChecked(),
            "gpu_index": int(self.settings.get("gpu_index", 0)),
            "use_local_file_cache": self.chk_local_cache.isChecked(),
            "auto_update_localization": self.chk_localize.isChecked(),
            "slate": self.chk_slate.isChecked(),
            "frame_step": self.s_step.value(),
            "custom_frames_text": range_str if (range_str and custom_f1 is None) else "",
            "live_pid": self.payload.get("pid"),
        }

        nuke_exe = (
            self.payload.get("nuke_exe")
            or self.settings.get("nuke_executable")
            or trender_paths.get_default_nuke_executable()
        )
        paths = []
        for w in selected:
            f1 = custom_f1 if custom_f1 is not None else w.get("first", self.payload.get("first_frame", 1))
            f2 = custom_f2 if custom_f2 is not None else w.get("last", self.payload.get("last_frame", 100))
            w_extra = dict(extra)
            w_name = w.get("name") or ""
            if w_name in self._fixed_write_overrides:
                w_extra["write_path_override"] = {w_name: self._fixed_write_overrides[w_name]}
            jp = trender_nk_parser.build_job_from_write(
                script_path=script_path,
                write_info=w,
                first_frame=f1,
                last_frame=f2,
                fps=self.payload.get("fps", 24.0),
                format_text=self.payload.get("format", ""),
                nuke_exe=nuke_exe,
                extra_options=w_extra,
                snapshot_source=snapshot_src,
                pass_env_prefixes=self.settings.get("pass_env", []),
            )
            paths.append(str(jp))

        self.start_now = start_now
        self.created_job_paths = paths
        self.accept()


class RenderFinishedPopup(QtWidgets.QDialog):
    """Non-blocking notification popup when a render completes, with quick actions."""

    def __init__(self, engine, parent=None):
        super().__init__(parent)
        self.engine = engine
        self.setWindowTitle("Render Finished — RENDER+")
        self.setWindowFlags(self.windowFlags() | QtCore.Qt.WindowStaysOnTopHint)
        self.setMinimumWidth(420)

        lay = QtWidgets.QVBoxLayout(self)
        title = QtWidgets.QLabel("<b>Render Completed: %s</b> (%s)" % (engine.name, engine.write_names))
        lay.addWidget(title)

        out_path = engine.outputs[0][1] if engine.outputs else ""
        info = QtWidgets.QLabel(
            "Frames: %d | Elapsed: %s\nOutput: %s"
            % (len(engine.frames), "%.1fs" % (engine.elapsed() or 0.0), out_path)
        )
        info.setWordWrap(True)
        lay.addWidget(info)

        row = QtWidgets.QHBoxLayout()
        b_read = QtWidgets.QPushButton("Insert Read in Nuke")
        b_open = QtWidgets.QPushButton("Open Output Folder")
        b_close = QtWidgets.QPushButton("Close")
        b_close.setObjectName("primary")
        b_read.clicked.connect(lambda: self._insert_read(out_path))
        b_open.clicked.connect(lambda: self._open_folder(out_path))
        b_close.clicked.connect(self.close)
        row.addWidget(b_read)
        row.addWidget(b_open)
        row.addStretch(1)
        row.addWidget(b_close)
        lay.addLayout(row)

    def _insert_read(self, out_path):
        frames = sorted(self.engine.frames.keys())
        f1 = frames[0] if frames else self.engine.job.get("first", 1)
        f2 = frames[-1] if frames else self.engine.job.get("last", 100)
        ok = trender_live_nuke.insert_read_in_live_nuke(out_path, f1, f2, pid=self.engine.job.get("live_pid"))
        if not ok:
            QtWidgets.QMessageBox.information(
                self,
                "RENDER+",
                "No active Tier 1 Live Nuke Bridge found.\nInstall the Nuke Hook in Settings and keep Nuke open.",
            )

    def _open_folder(self, out_path):
        folder = os.path.dirname(out_path) if out_path else ""
        if folder and os.path.isdir(folder):
            if os.name == "nt":
                os.startfile(folder)
            else:
                import subprocess, sys
                subprocess.Popen(["open" if sys.platform == "darwin" else "xdg-open", folder])


class KitsuLoginDialog(QtWidgets.QDialog):
    """Standalone Kitsu login & project picker dialog for RENDER+."""

    def __init__(self, settings, parent=None):
        super().__init__(parent)
        self.settings = settings
        self.result_cfg = {}
        self.setWindowTitle("Kitsu Connection — RENDER+")
        self.setMinimumWidth(460)
        self._build()

    def _build(self):
        import trender_kitsu
        lay = QtWidgets.QVBoxLayout(self)
        form = QtWidgets.QFormLayout()

        self.e_url = QtWidgets.QLineEdit(self.settings.get("kitsu_url") or "")
        self.e_url.setPlaceholderText("https://kitsu.studio.com")
        self.e_email = QtWidgets.QLineEdit(self.settings.get("kitsu_email") or "")
        self.e_pass = QtWidgets.QLineEdit()
        self.e_pass.setEchoMode(QtWidgets.QLineEdit.Password)
        self.e_token = QtWidgets.QLineEdit(self.settings.get("kitsu_token") or "")
        self.e_token.setPlaceholderText("(Optional) Paste access token or login with email/password")
        self.chk_ssl = QtWidgets.QCheckBox("Verify SSL certificates")
        self.chk_ssl.setChecked(bool(self.settings.get("kitsu_verify_ssl", True)))

        self.c_project = QtWidgets.QComboBox()
        cur_pid = self.settings.get("kitsu_project_id") or ""
        cur_pname = self.settings.get("kitsu_project_name") or ""
        if cur_pid:
            self.c_project.addItem(cur_pname or cur_pid, cur_pid)

        form.addRow("Kitsu URL:", self.e_url)
        form.addRow("Email:", self.e_email)
        form.addRow("Password:", self.e_pass)
        form.addRow("Access Token:", self.e_token)
        form.addRow("", self.chk_ssl)
        form.addRow("Project:", self.c_project)
        lay.addLayout(form)

        self.l_status = QtWidgets.QLabel("")
        self.l_status.setWordWrap(True)
        lay.addWidget(self.l_status)

        row = QtWidgets.QHBoxLayout()
        b_sync = QtWidgets.QPushButton("Sync from Data Kitsu Tools")
        b_test = QtWidgets.QPushButton("Connect && Load Projects")
        b_sync.clicked.connect(lambda: self._sync_dkt(trender_kitsu))
        b_test.clicked.connect(lambda: self._connect(trender_kitsu))
        row.addWidget(b_sync)
        row.addWidget(b_test)
        row.addStretch(1)
        lay.addLayout(row)

        btns = QtWidgets.QDialogButtonBox(QtWidgets.QDialogButtonBox.Save | QtWidgets.QDialogButtonBox.Cancel)
        btns.accepted.connect(self._on_save)
        btns.rejected.connect(self.reject)
        lay.addWidget(btns)

    def _sync_dkt(self, trender_kitsu):
        dkt = trender_kitsu.read_dkt_session()
        if not dkt.get("kitsu_url"):
            self.l_status.setText("No saved Kitsu session found in Data Kitsu Tools.")
            return
        self.e_url.setText(dkt.get("kitsu_url", ""))
        self.e_token.setText(dkt.get("kitsu_token", ""))
        self.chk_ssl.setChecked(bool(dkt.get("kitsu_verify_ssl", True)))
        if dkt.get("kitsu_project_id"):
            self.c_project.clear()
            self.c_project.addItem(dkt.get("kitsu_project_name") or dkt["kitsu_project_id"], dkt["kitsu_project_id"])
        self.l_status.setText("Synced session from Data Kitsu Tools.")

    def _connect(self, trender_kitsu):
        url = self.e_url.text().strip()
        if not url:
            self.l_status.setText("Enter Kitsu URL first.")
            return
        try:
            client = trender_kitsu.KitsuRestClient(
                url=url,
                access_token=self.e_token.text().strip(),
                verify_ssl=self.chk_ssl.isChecked(),
            )
            if self.e_email.text().strip() and self.e_pass.text():
                client.login(self.e_email.text().strip(), self.e_pass.text())
                self.e_token.setText(client.access_token)
            projects = client.get_projects()
            self.c_project.clear()
            for p in projects:
                self.c_project.addItem(str(p.get("name") or p.get("id")), str(p.get("id")))
            self.l_status.setText("Connected! Loaded %d open project(s)." % len(projects))
        except Exception as exc:
            self.l_status.setText("Error: %s" % exc)

    def _on_save(self):
        self.result_cfg = {
            "kitsu_url": self.e_url.text().strip(),
            "kitsu_email": self.e_email.text().strip(),
            "kitsu_token": self.e_token.text().strip(),
            "kitsu_verify_ssl": self.chk_ssl.isChecked(),
            "kitsu_project_id": self.c_project.currentData() or "",
            "kitsu_project_name": self.c_project.currentText().strip(),
        }
        self.accept()


class KitsuFilterDialog(QtWidgets.QDialog):
    """Fetch Kitsu project tasks filtered by Department and Status to auto-select matching .nk shots."""

    _optionsReady = QtCore.Signal(object, str)
    _shotsReady = QtCore.Signal(object, str)

    def __init__(self, settings, parent=None):
        super().__init__(parent)
        self.settings = settings
        self.matched_shot_names = []
        self._loading = False
        self.setWindowTitle("Filter Shots from Kitsu — RENDER+")
        self.setMinimumSize(460, 420)
        self._optionsReady.connect(self._on_options_ready)
        self._shotsReady.connect(self._on_shots_ready)
        self._build()
        QtCore.QTimer.singleShot(50, lambda: self._load_options(""))

    def _build(self):
        lay = QtWidgets.QVBoxLayout(self)
        form = QtWidgets.QFormLayout()
        self.c_project = QtWidgets.QComboBox()
        self.c_project.currentIndexChanged.connect(self._on_project_changed)
        self.c_task_type = QtWidgets.QComboBox()
        self.c_person = QtWidgets.QComboBox()
        form.addRow("Project:", self.c_project)
        form.addRow("Department:", self.c_task_type)
        form.addRow("Artist / User:", self.c_person)
        lay.addLayout(form)

        lay.addWidget(QtWidgets.QLabel("Task Statuses (check one or more):"))
        self.list_statuses = QtWidgets.QListWidget()
        lay.addWidget(self.list_statuses, 1)

        self.l_status = QtWidgets.QLabel("Loading Kitsu metadata...")
        self.l_status.setStyleSheet("color: #aaaaaa;")
        self.l_status.setWordWrap(True)
        lay.addWidget(self.l_status)

        row = QtWidgets.QHBoxLayout()
        row.addStretch(1)
        b_cancel = QtWidgets.QPushButton("Cancel")
        b_cancel.clicked.connect(self.reject)
        self.b_fetch = QtWidgets.QPushButton("Fetch & Auto-Check Shots")
        self.b_fetch.setStyleSheet("font-weight: bold; background: #e8922f; color: #111111; padding: 5px 12px;")
        self.b_fetch.clicked.connect(self._on_fetch)
        row.addWidget(b_cancel)
        row.addWidget(self.b_fetch)
        lay.addLayout(row)

    def _load_options(self, project_id):
        self._loading = True
        self.b_fetch.setEnabled(False)
        self.l_status.setText("Connecting to Kitsu...")

        def _work():
            try:
                opts = trender_kitsu.fetch_kitsu_filter_options(self.settings, project_id=project_id)
                self._optionsReady.emit(opts, "")
            except Exception as exc:
                self._optionsReady.emit(None, str(exc))

        threading.Thread(target=_work, daemon=True).start()

    def _on_project_changed(self, _idx):
        if self._loading:
            return
        pid = self.c_project.currentData() or ""
        if pid:
            self._load_options(pid)

    @QtCore.Slot(object, str)
    def _on_options_ready(self, opts, err):
        self._loading = True
        try:
            self.b_fetch.setEnabled(bool(opts))
            if err or not opts:
                self.l_status.setText("Kitsu error: %s" % (err or "Could not load projects."))
                return
            self.c_project.clear()
            for p in opts.get("projects") or []:
                self.c_project.addItem(str(p.get("name") or p.get("id")), str(p.get("id")))
            pid = str(opts.get("project_id") or "")
            p_idx = self.c_project.findData(pid)
            if p_idx >= 0:
                self.c_project.setCurrentIndex(p_idx)

            self.c_task_type.clear()
            self.c_task_type.addItem("All Departments", "")
            for tt in opts.get("task_types") or []:
                self.c_task_type.addItem(str(tt.get("name") or tt.get("id")), str(tt.get("id")))

            self.c_person.clear()
            self.c_person.addItem("All Artists", "")
            saved_email = str(self.settings.get("kitsu_email") or "").strip().lower()
            pre_idx = 0
            for p_idx_u, prs in enumerate(opts.get("persons") or [], start=1):
                self.c_person.addItem(str(prs.get("name") or prs.get("id")), str(prs.get("id")))
                if saved_email and str(prs.get("email") or "").strip().lower() == saved_email:
                    pre_idx = p_idx_u
            if pre_idx:
                self.c_person.setCurrentIndex(pre_idx)

            self.list_statuses.clear()
            for st in opts.get("statuses") or []:
                short = str(st.get("short_name") or "").strip()
                name = str(st.get("name") or "").strip()
                label = "%s (%s)" % (name, short) if short and short.lower() != name.lower() else (name or short)
                it = QtWidgets.QListWidgetItem(label)
                it.setFlags(it.flags() | QtCore.Qt.ItemIsUserCheckable)
                it.setCheckState(QtCore.Qt.Unchecked)
                it.setData(QtCore.Qt.UserRole, str(st.get("id") or ""))
                self.list_statuses.addItem(it)
            self.l_status.setText("Loaded %d task types, %d artists, %d statuses." % (
                len(opts.get("task_types") or []),
                len(opts.get("persons") or []),
                len(opts.get("statuses") or []),
            ))
        finally:
            self._loading = False

    def _on_fetch(self):
        pid = str(self.c_project.currentData() or "")
        tt_id = str(self.c_task_type.currentData() or "")
        person_id = str(self.c_person.currentData() or "")
        st_ids = []
        for i in range(self.list_statuses.count()):
            it = self.list_statuses.item(i)
            if it.checkState() == QtCore.Qt.Checked:
                st_ids.append(it.data(QtCore.Qt.UserRole))
        self.b_fetch.setEnabled(False)
        self.l_status.setText("Fetching matching shots from Kitsu...")

        def _work():
            try:
                names = trender_kitsu.fetch_kitsu_shots_by_filter(
                    self.settings, project_id=pid, task_type_id=tt_id, status_ids=st_ids, person_id=person_id,
                )
                self._shotsReady.emit(names, "")
            except Exception as exc:
                self._shotsReady.emit(None, str(exc))

        threading.Thread(target=_work, daemon=True).start()

    @QtCore.Slot(object, str)
    def _on_shots_ready(self, names, err):
        self.b_fetch.setEnabled(True)
        if err:
            self.l_status.setText("Error fetching shots: %s" % err)
            return
        self.matched_shot_names = list(names or [])
        if not self.matched_shot_names:
            self.l_status.setText("No Kitsu shots matched that filter.")
            return
        self.accept()


class BatchShotScannerDialog(QtWidgets.QDialog):
    """Scan folders or dropped .nk lists, choose shot/version/Write node, and batch add to RENDER+."""

    _scanProgress = QtCore.Signal(int, int, str)
    _scanFinished = QtCore.Signal(object, object, str)
    _inspectFinished = QtCore.Signal(str)

    def __init__(self, settings, existing_outputs=None, initial_folder="", initial_files=None, parent=None):
        super().__init__(parent)
        self.settings = settings or {}
        self.existing_outputs = {os.path.normcase(str(x).replace("\\", "/")) for x in (existing_outputs or []) if x}
        self.initial_folder = str(initial_folder or "").strip()
        self.initial_files = [str(p) for p in (initial_files or []) if p]
        self.created_job_paths = []
        self.action = "queue"
        self.skip_existing = True
        self.updated_scan_roots = list(self.settings.get("batch_scan_roots") or [])

        self._raw_entries = []
        self._visible_entries = []
        self._checked_keys = set()
        self._cancel_event = threading.Event()
        self._scanning = False
        self._table_populating = False

        self._scanProgress.connect(self._on_scan_progress)
        self._scanFinished.connect(self._on_scan_finished)
        self._inspectFinished.connect(self._on_inspect_finished)

        self.setWindowTitle("Batch Shot Scanner — RENDER+")
        self.setMinimumSize(1020, 650)
        self._build()

        if self.initial_files:
            QtCore.QTimer.singleShot(40, lambda: self.scan_files(self.initial_files))
        elif self.initial_folder and os.path.isdir(self.initial_folder):
            self.c_root.setEditText(self.initial_folder)
            QtCore.QTimer.singleShot(40, lambda: self.start_scan(force_full=False))

    def _build(self):
        lay = QtWidgets.QVBoxLayout(self)
        lay.setSpacing(8)

        # Row 1: Source folder bar
        src_row = QtWidgets.QHBoxLayout()
        src_row.addWidget(QtWidgets.QLabel("Folder:"))
        self.c_root = QtWidgets.QComboBox()
        self.c_root.setEditable(True)
        for root in self.updated_scan_roots:
            if root:
                self.c_root.addItem(root)
        self.c_root.setSizePolicy(QtWidgets.QSizePolicy.Expanding, QtWidgets.QSizePolicy.Fixed)
        src_row.addWidget(self.c_root, 1)

        self.b_browse = QtWidgets.QPushButton("Browse…")
        self.b_browse.clicked.connect(self._on_browse)
        self.b_scan = QtWidgets.QPushButton("Scan")
        self.b_scan.setStyleSheet("font-weight: bold;")
        self.b_scan.setToolTip("Load instant CSV index cache + quick-check known shot folders for new versions")
        self.b_scan.clicked.connect(lambda: self.start_scan(force_full=False))
        self.b_full_scan = QtWidgets.QPushButton("Full Rescan")
        self.b_full_scan.setToolTip("Multi-threaded full tree walk to discover brand-new shot folders")
        self.b_full_scan.clicked.connect(lambda: self.start_scan(force_full=True))
        self.b_stop = QtWidgets.QPushButton("Stop")
        self.b_stop.setEnabled(False)
        self.b_stop.clicked.connect(self._on_stop_scan)
        self.b_export_csv = QtWidgets.QPushButton("Export CSV…")
        self.b_export_csv.setToolTip("Save current scanned shot list to a CSV file")
        self.b_export_csv.clicked.connect(self._on_export_csv)
        self.c_recursive = QtWidgets.QCheckBox("Recursive")
        self.c_recursive.setChecked(True)
        for w in (self.b_browse, self.b_scan, self.b_full_scan, self.b_stop, self.b_export_csv, self.c_recursive):
            src_row.addWidget(w)
        lay.addLayout(src_row)

        # Row 2: Filter & Kitsu/Shot-list bar
        flt_row = QtWidgets.QHBoxLayout()
        flt_row.addWidget(QtWidgets.QLabel("Search:"))
        self.e_search = QtWidgets.QLineEdit()
        self.e_search.setPlaceholderText("e.g. R1, tom  or  SC01*comp (combine keywords with , or *)")
        self.e_search.textChanged.connect(self._apply_filters)
        flt_row.addWidget(self.e_search, 1)

        flt_row.addWidget(QtWidgets.QLabel("Dept:"))
        self.c_dept = QtWidgets.QComboBox()
        for lbl, val in (("All", ""), ("Comp", "comp"), ("Prep", "prep"), ("Other", "other")):
            self.c_dept.addItem(lbl, val)
        self.c_dept.currentIndexChanged.connect(self._apply_filters)
        flt_row.addWidget(self.c_dept)

        flt_row.addWidget(QtWidgets.QLabel("Status:"))
        self.c_status = QtWidgets.QComboBox()
        for lbl, val in (
            ("All", ""),
            ("Unrendered / Partial", "unrendered_partial"),
            ("Outdated (.nk newer)", "outdated"),
            ("Done", "done"),
        ):
            self.c_status.addItem(lbl, val)
        self.c_status.currentIndexChanged.connect(self._apply_filters)
        flt_row.addWidget(self.c_status)

        self.c_latest_only = QtWidgets.QCheckBox("1 row / shot")
        self.c_latest_only.setToolTip("Group all versions of each shot into 1 row with a Version dropdown")
        self.c_latest_only.setChecked(True)
        self.c_latest_only.toggled.connect(self._apply_filters)
        flt_row.addWidget(self.c_latest_only)

        self.c_strict_name = QtWidgets.QCheckBox("Strict *_v##.nk")
        self.c_strict_name.setToolTip("Only accept shot scripts like SHOW_SEQ_0010_Artist-comp_v01.nk (rejects autosave, bak, bckp, ~)")
        self.c_strict_name.setChecked(True)
        self.c_strict_name.toggled.connect(self._apply_filters)
        flt_row.addWidget(self.c_strict_name)

        self.b_paste_list = QtWidgets.QPushButton("Paste Shot List…")
        self.b_paste_list.setToolTip("Paste shot names or .nk paths to auto-check matching rows")
        self.b_paste_list.clicked.connect(self._on_paste_shot_list)
        flt_row.addWidget(self.b_paste_list)

        self.b_kitsu_filter = QtWidgets.QPushButton("Kitsu Filter…")
        self.b_kitsu_filter.setToolTip("Fetch shots from Kitsu by Project / Dept / Status and auto-check matching .nk files")
        self.b_kitsu_filter.clicked.connect(self._on_kitsu_filter)
        flt_row.addWidget(self.b_kitsu_filter)
        lay.addLayout(flt_row)

        # Row 3: Quick-select & scan telemetry
        qsel = QtWidgets.QHBoxLayout()
        for text, slot in (
            ("Select All", lambda: self._quick_select("all")),
            ("Select None", lambda: self._quick_select("none")),
            ("Select Unrendered", lambda: self._quick_select("unrendered")),
            ("Select Outdated", lambda: self._quick_select("outdated")),
        ):
            b = QtWidgets.QPushButton(text)
            b.clicked.connect(slot)
            qsel.addWidget(b)
        self.b_inspect_sel = QtWidgets.QPushButton("Inspect Selected")
        self.b_inspect_sel.setToolTip("Parse Write nodes & check On Disk frames only for checked shots")
        self.b_inspect_sel.clicked.connect(self._on_inspect_selected)
        qsel.addWidget(self.b_inspect_sel)
        qsel.addStretch(1)
        self.l_scan_status = QtWidgets.QLabel("Pick a folder or drop .nk files.")
        self.l_scan_status.setStyleSheet("color: #aaaaaa;")
        qsel.addWidget(self.l_scan_status)
        self.l_count = QtWidgets.QLabel("Selected: 0")
        self.l_count.setStyleSheet("font-weight: bold; color: #e8922f; padding-left: 10px;")
        qsel.addWidget(self.l_count)
        lay.addLayout(qsel)

        # Row 4: Shots Table
        self.table = QtWidgets.QTableWidget(0, 8)
        self.table.setHorizontalHeaderLabels(["Use", "Shot", "Version", "Dept / Script", "Write Node", "Range", "On Disk", "Modified"])
        self.table.verticalHeader().hide()
        self.table.setSelectionBehavior(QtWidgets.QAbstractItemView.SelectRows)
        self.table.setContextMenuPolicy(QtCore.Qt.CustomContextMenu)
        self.table.customContextMenuRequested.connect(self._on_table_context_menu)
        self.table.itemChanged.connect(self._on_table_item_changed)
        hdr = self.table.horizontalHeader()
        hdr.setSectionResizeMode(0, QtWidgets.QHeaderView.ResizeToContents)
        hdr.setSectionResizeMode(1, QtWidgets.QHeaderView.Interactive)
        hdr.setSectionResizeMode(2, QtWidgets.QHeaderView.Interactive)
        hdr.setSectionResizeMode(3, QtWidgets.QHeaderView.Stretch)
        hdr.setSectionResizeMode(4, QtWidgets.QHeaderView.Interactive)
        hdr.setSectionResizeMode(5, QtWidgets.QHeaderView.ResizeToContents)
        hdr.setSectionResizeMode(6, QtWidgets.QHeaderView.ResizeToContents)
        hdr.setSectionResizeMode(7, QtWidgets.QHeaderView.ResizeToContents)
        self.table.setColumnWidth(1, 145)
        self.table.setColumnWidth(2, 165)
        self.table.setColumnWidth(4, 145)
        lay.addWidget(self.table, 1)

        # Row 5: Shared Preset & Flags
        foot = QtWidgets.QGroupBox("Shared Render Settings for Selected Shots")
        flay = QtWidgets.QVBoxLayout(foot)
        prow = QtWidgets.QHBoxLayout()
        prow.addWidget(QtWidgets.QLabel("Preset:"))
        self.c_preset = QtWidgets.QComboBox()
        for name in sorted(trender_api.load_presets().keys()):
            self.c_preset.addItem(name)
        prow.addWidget(self.c_preset, 1)
        b_load = QtWidgets.QPushButton("Load")
        b_load.clicked.connect(self._on_load_preset)
        prow.addWidget(b_load)
        prow.addSpacing(12)
        prow.addWidget(QtWidgets.QLabel("Step:"))
        self.s_step = QtWidgets.QSpinBox()
        self.s_step.setRange(1, 100)
        self.s_step.setValue(1)
        prow.addWidget(self.s_step)
        self.c_skip_existing = QtWidgets.QCheckBox("Skip shots already in Queue")
        self.c_skip_existing.setChecked(True)
        prow.addWidget(self.c_skip_existing)
        flay.addLayout(prow)

        grid = QtWidgets.QGridLayout()
        self.c_nukex = QtWidgets.QCheckBox("Use NukeX (--nukex)")
        self.c_gpu = QtWidgets.QCheckBox("Use GPU (--gpu)")
        self.c_local_cache = QtWidgets.QCheckBox("Use Local File Cache")
        self.c_proxy = QtWidgets.QCheckBox("Proxy Mode (-p)")
        self.c_auto_loc = QtWidgets.QCheckBox("Auto-Update Localization")
        self.c_slate = QtWidgets.QCheckBox("Slate Frame")
        self.c_nukex.setChecked(bool(self.settings.get("use_nukex", False)))
        self.c_gpu.setChecked(bool(self.settings.get("use_gpu", True)))
        self.c_local_cache.setChecked(bool(self.settings.get("use_local_file_cache", True)))
        self.c_proxy.setChecked(bool(self.settings.get("proxy_mode", False)))
        self.c_auto_loc.setChecked(bool(self.settings.get("auto_update_localization", False)))
        self.c_slate.setChecked(bool(self.settings.get("slate", True)))
        grid.addWidget(self.c_nukex, 0, 0)
        grid.addWidget(self.c_gpu, 0, 1)
        grid.addWidget(self.c_local_cache, 0, 2)
        grid.addWidget(self.c_proxy, 1, 0)
        grid.addWidget(self.c_auto_loc, 1, 1)
        grid.addWidget(self.c_slate, 1, 2)
        flay.addLayout(grid)
        lay.addWidget(foot)

        # Row 6: Actions
        act_row = QtWidgets.QHBoxLayout()
        act_row.addStretch(1)
        b_cancel = QtWidgets.QPushButton("Cancel")
        b_cancel.clicked.connect(self.reject)
        self.b_add_queue = QtWidgets.QPushButton("Add to Queue (0)")
        self.b_add_render = QtWidgets.QPushButton("Add && Render Now (0)")
        self.b_add_render.setStyleSheet("font-weight: bold; background: #e8922f; color: #111111; padding: 6px 14px;")
        self.b_add_farm = QtWidgets.QPushButton("Add && Render on Farm (0)")
        self.b_add_farm.setStyleSheet("font-weight: bold; background: #2e6b9e; color: #ffffff; padding: 6px 14px;")
        self.b_add_queue.clicked.connect(lambda: self._accept_with("queue"))
        self.b_add_render.clicked.connect(lambda: self._accept_with("render"))
        self.b_add_farm.clicked.connect(lambda: self._accept_with("farm"))
        for b in (b_cancel, self.b_add_queue, self.b_add_render, self.b_add_farm):
            act_row.addWidget(b)
        lay.addLayout(act_row)
        self._update_selected_counts()

    def _on_browse(self):
        start_dir = self.c_root.currentText().strip() or os.path.expanduser("~")
        folder = QtWidgets.QFileDialog.getExistingDirectory(self, "Select Shot / Sequence Folder — RENDER+", start_dir)
        if folder:
            self.c_root.setEditText(folder)
            self.start_scan(force_full=False)

    def _remember_root(self, folder):
        norm = os.path.abspath(folder).replace("\\", "/")
        roots = [r for r in self.updated_scan_roots if os.path.normcase(r) != os.path.normcase(norm)]
        roots.insert(0, norm)
        self.updated_scan_roots = roots[:10]
        self.c_root.blockSignals(True)
        self.c_root.clear()
        for r in self.updated_scan_roots:
            self.c_root.addItem(r)
        self.c_root.setEditText(norm)
        self.c_root.blockSignals(False)

    def start_scan(self, force_full=False):
        folder = self.c_root.currentText().strip()
        if not folder or not os.path.isdir(folder):
            QtWidgets.QMessageBox.warning(self, "Batch Shot Scanner", "Please choose a valid folder to scan.")
            return
        self._remember_root(folder)
        rec = self.c_recursive.isChecked()
        strict = self.c_strict_name.isChecked()

        # Instant CSV preload on open / Quick Refresh before background diff finishes
        if not force_full and trender_batch_scan.cache_csv_path(folder).is_file():
            t0 = time.time()
            cached = trender_batch_scan.load_scan_cache_csv(folder)
            if strict:
                cached = [e for e in cached if not trender_batch_scan.should_skip_nk(e["script_path"], root_dir=folder, strict=True)]
            if cached:
                self.load_entries(cached)
                self.l_scan_status.setText(
                    "Instant CSV load (%d scripts in %.3fs) — checking new versions..." % (len(cached), time.time() - t0)
                )

        def _do(ce, cb):
            st = {}
            res = trender_batch_scan.scan_nk_folder(
                folder, recursive=rec, strict=strict, use_cache=True, force_full=force_full,
                cancel_event=ce, progress_cb=cb, stats_out=st,
            )
            return res, st

        self._begin_bg_scan(_do)

    def scan_files(self, paths):
        files = list(paths or [])
        strict = self.c_strict_name.isChecked()
        self._begin_bg_scan(lambda ce, cb: (trender_batch_scan.scan_nk_files(files, strict=strict, cancel_event=ce, progress_cb=cb), {"mode": "files"}))

    def _begin_bg_scan(self, worker_fn):
        self._cancel_event.set()
        self._cancel_event = threading.Event()
        ce = self._cancel_event
        self._scanning = True
        self.b_scan.setEnabled(False)
        self.b_full_scan.setEnabled(False)
        self.b_stop.setEnabled(True)
        if not self._raw_entries:
            self.l_scan_status.setText("Scanning...")

        def _work():
            try:
                res, stats = worker_fn(ce, lambda i, n, fn: self._scanProgress.emit(i, n, fn))
                self._scanFinished.emit(res, stats or {}, "")
            except Exception as exc:
                self._scanFinished.emit([], {}, str(exc))

        threading.Thread(target=_work, daemon=True).start()

    def _on_stop_scan(self):
        self._cancel_event.set()
        self.b_stop.setEnabled(False)
        self.l_scan_status.setText("Stopping scan...")

    def _on_export_csv(self):
        entries = self._visible_entries or self._raw_entries
        if not entries:
            QtWidgets.QMessageBox.information(self, "Export CSV", "No scanned shots to export.")
            return
        dest, _ = QtWidgets.QFileDialog.getSaveFileName(
            self, "Export Scanned Shots CSV — RENDER+",
            os.path.join(os.path.expanduser("~"), "trender_shots_scan.csv"),
            "CSV Files (*.csv)",
        )
        if not dest:
            return
        trender_batch_scan.export_scan_csv(dest, entries)
        QtWidgets.QMessageBox.information(self, "Export CSV", "Exported %d shot(s) to:\n%s" % (len(entries), dest))

    @QtCore.Slot(int, int, str)
    def _on_scan_progress(self, idx, total, filename):
        self.l_scan_status.setText("Parsing %d/%d: %s" % (idx, total, filename))

    @QtCore.Slot(object, object, str)
    def _on_scan_finished(self, entries, stats, err):
        self._scanning = False
        self.b_scan.setEnabled(True)
        self.b_full_scan.setEnabled(True)
        self.b_stop.setEnabled(False)
        if err:
            self.l_scan_status.setText("Scan error: %s" % err)
            return
        self.load_entries(entries or [])
        if isinstance(stats, dict) and "elapsed" in stats:
            self.l_scan_status.setText(
                "%s scan: %d script(s) in %.2fs (%d cached, %d new)" % (
                    stats.get("mode", "scan").capitalize(),
                    len(entries or []),
                    float(stats.get("elapsed") or 0.0),
                    int(stats.get("cached_hits") or 0),
                    int(stats.get("parsed_new") or 0),
                )
            )

    def load_entries(self, entries):
        """Load scanned ShotEntry dicts into the table (also callable directly in tests)."""
        self._raw_entries = list(entries or [])
        trender_batch_scan.group_latest_versions(self._raw_entries)
        self._checked_keys.clear()
        self._apply_filters()
        self.l_scan_status.setText("Found %d script(s)." % len(self._raw_entries))

    def _apply_filters(self):
        if not self._raw_entries:
            self._visible_entries = []
            self._rebuild_table()
            return
        strict = self.c_strict_name.isChecked()
        needle = self.e_search.text().strip().lower()
        dept = str(self.c_dept.currentData() or "")
        st_filter = str(self.c_status.currentData() or "")

        filtered_raw = []
        for ent in self._raw_entries:
            if strict and trender_batch_scan.should_skip_nk(ent["script_path"], strict=True):
                continue
            if dept and ent.get("department") != dept:
                continue
            if needle and not trender_batch_scan.matches_search_query(ent, needle):
                continue
            filtered_raw.append(ent)

        pool = trender_batch_scan.group_latest_versions(filtered_raw) if self.c_latest_only.isChecked() else filtered_raw
        vis = []
        for ent in pool:
            dst = (ent.get("disk_status") or {}).get("status", "")
            if st_filter == "unrendered_partial" and dst not in ("unrendered", "partial", "outdated"):
                continue
            elif st_filter == "outdated" and dst != "outdated":
                continue
            elif st_filter == "done" and dst != "done":
                continue
            vis.append(ent)
        self._visible_entries = vis
        self._rebuild_table()

    def _rebuild_table(self):
        self._table_populating = True
        try:
            self.table.setRowCount(len(self._visible_entries))
            for r, ent in enumerate(self._visible_entries):
                self._populate_row(r, ent)
        finally:
            self._table_populating = False
        self._update_selected_counts()

    def _populate_row(self, row, ent):
        # Col 0: Checkable Use
        chk = QtWidgets.QTableWidgetItem("")
        chk.setFlags(QtCore.Qt.ItemIsUserCheckable | QtCore.Qt.ItemIsEnabled | QtCore.Qt.ItemIsSelectable)
        chk.setCheckState(QtCore.Qt.Checked if ent["script_path"] in self._checked_keys else QtCore.Qt.Unchecked)
        self.table.setItem(row, 0, chk)

        # Col 1: Shot
        it_shot = QtWidgets.QTableWidgetItem(ent.get("shot_name") or ent.get("script_name"))
        it_shot.setFlags(it_shot.flags() & ~QtCore.Qt.ItemIsEditable)
        it_shot.setToolTip(ent.get("script_path", ""))
        self.table.setItem(row, 1, it_shot)

        # Col 2: Version dropdown ComboBox (1 row per shot with all versions selectable)
        vers = ent.get("all_versions") or [ent]
        cb_ver = QtWidgets.QComboBox()
        distinct_tags = {v.get("task_tag", "") for v in vers if v.get("task_tag")}
        multi_tags = len(distinct_tags) > 1
        active_v_idx = 0
        for idx_v, v_ent in enumerate(vers):
            ver_lbl = v_ent.get("version_label") or "-"
            tag = v_ent.get("task_tag") or ""
            if multi_tags and tag:
                item_lbl = "%s (%s)%s" % (ver_lbl, tag, " ★" if idx_v == 0 and len(vers) > 1 else "")
            else:
                item_lbl = "%s%s" % (ver_lbl, " (Latest)" if idx_v == 0 and len(vers) > 1 else "")
            cb_ver.addItem(item_lbl, v_ent["script_path"])
            ts = datetime.datetime.fromtimestamp(v_ent.get("mtime") or 0).strftime("%Y-%m-%d %H:%M") if v_ent.get("mtime") else ""
            dlbl = (v_ent.get("disk_status") or {}).get("label", "-")
            cb_ver.setItemData(idx_v, "%s  |  %s  |  %s" % (v_ent.get("script_name", ""), ts, dlbl), QtCore.Qt.ToolTipRole)
            if v_ent["script_path"] == ent["script_path"]:
                active_v_idx = idx_v
        cb_ver.setCurrentIndex(active_v_idx)
        cb_ver.setEnabled(len(vers) > 1)
        cb_ver.currentIndexChanged.connect(lambda idx, rr=row, vv=vers: self._on_ver_combo_changed(rr, idx, vv))
        self.table.setCellWidget(row, 2, cb_ver)

        # Col 3: Dept / Script
        it_scr = QtWidgets.QTableWidgetItem("[%s] %s" % (ent.get("department", "other"), ent.get("script_name", "")))
        it_scr.setFlags(it_scr.flags() & ~QtCore.Qt.ItemIsEditable)
        it_scr.setToolTip(ent.get("script_path", ""))
        self.table.setItem(row, 3, it_scr)

        # Col 4: Write Node Combo (lazy until .nk is inspected)
        writes = ent.get("write_nodes") or []
        is_parsed = bool(ent.get("parsed"))
        cb_w = QtWidgets.QComboBox()
        if not is_parsed:
            cb_w.addItem("Auto (on Add)", "")
            cb_w.setEnabled(False)
            cb_w.setToolTip("Filename-only mode: Write node is parsed automatically when adding or clicking Inspect Selected")
        else:
            for w in writes:
                cb_w.addItem(w.get("name") or "Write", w.get("output") or "")
            w_idx = min(max(0, int(ent.get("selected_write_idx") or 0)), max(0, len(writes) - 1))
            if writes:
                cb_w.setCurrentIndex(w_idx)
                cb_w.setToolTip(writes[w_idx].get("output") or "")
            else:
                cb_w.addItem("(No Writes)", "")
                cb_w.setEnabled(False)
            cb_w.currentIndexChanged.connect(lambda idx, rr=row: self._on_row_write_changed(rr, idx))
        self.table.setCellWidget(row, 4, cb_w)

        # Col 5: Range (editable; 'Auto' when uninspected)
        if is_parsed and ent.get("first_frame") is not None and ent.get("last_frame") is not None:
            rng_txt = "%d-%d" % (ent.get("first_frame", 1), ent.get("last_frame", 100))
        else:
            rng_txt = "Auto"
        it_rng = QtWidgets.QTableWidgetItem(rng_txt)
        self.table.setItem(row, 5, it_rng)

        # Col 6: On Disk badge
        ds = ent.get("disk_status") or {}
        st_key = ds.get("status", "")
        it_disk = QtWidgets.QTableWidgetItem(ds.get("label", "-") if is_parsed else "-")
        it_disk.setFlags(it_disk.flags() & ~QtCore.Qt.ItemIsEditable)
        color_map = {
            "done": "#58c472", "outdated": "#f59f38", "partial": "#e5c07b",
            "unrendered": "#9aa0a6", "uninspected": "#777c82",
        }
        if st_key in color_map:
            it_disk.setForeground(QtGui.QBrush(QtGui.QColor(color_map[st_key])))
        elif not is_parsed:
            it_disk.setForeground(QtGui.QBrush(QtGui.QColor("#777c82")))
        self.table.setItem(row, 6, it_disk)

        # Col 7: Modified timestamp
        mtime_str = datetime.datetime.fromtimestamp(ent.get("mtime") or 0).strftime("%Y-%m-%d %H:%M") if ent.get("mtime") else "-"
        it_mod = QtWidgets.QTableWidgetItem(mtime_str)
        it_mod.setFlags(it_mod.flags() & ~QtCore.Qt.ItemIsEditable)
        self.table.setItem(row, 7, it_mod)

    def _on_ver_combo_changed(self, row, idx, vers):
        if self._table_populating or not (0 <= idx < len(vers)):
            return
        self._switch_row_version(row, vers[idx], auto_check=True)

    def _switch_row_version(self, row, target_entry, auto_check=True):
        if not (0 <= row < len(self._visible_entries)):
            return
        old = self._visible_entries[row]
        self._checked_keys.discard(old["script_path"])
        if auto_check or old["script_path"] in self._checked_keys:
            self._checked_keys.add(target_entry["script_path"])
        if not target_entry.get("all_versions") and old.get("all_versions"):
            target_entry["all_versions"] = old["all_versions"]
        self._visible_entries[row] = target_entry
        self._table_populating = True
        try:
            self._populate_row(row, target_entry)
        finally:
            self._table_populating = False
        self._update_selected_counts()

    def _on_row_write_changed(self, row, w_idx):
        if self._table_populating or not (0 <= row < len(self._visible_entries)):
            return
        ent = self._visible_entries[row]
        writes = ent.get("write_nodes") or []
        if not (0 <= w_idx < len(writes)):
            return
        ent["selected_write_idx"] = w_idx
        w = writes[w_idx]
        rng_item = self.table.item(row, 5)
        f1, f2 = self._parse_range_str(
            rng_item.text() if rng_item else "",
            ent.get("first_frame", 1),
            ent.get("last_frame", 100),
        )
        ds = trender_batch_scan.check_write_disk_status(w, f1, f2, ent.get("mtime", 0))
        ent["disk_status"] = ds
        it_disk = self.table.item(row, 6)
        if it_disk:
            self._table_populating = True
            it_disk.setText(ds.get("label", ""))
            color_map = {"done": "#58c472", "outdated": "#f59f38", "partial": "#e5c07b", "unrendered": "#9aa0a6"}
            if ds.get("status") in color_map:
                it_disk.setForeground(QtGui.QBrush(QtGui.QColor(color_map[ds["status"]])))
            self._table_populating = False

    def _on_table_item_changed(self, item):
        if self._table_populating or item is None:
            return
        row = item.row()
        if not (0 <= row < len(self._visible_entries)):
            return
        ent = self._visible_entries[row]
        if item.column() == 0:
            if item.checkState() == QtCore.Qt.Checked:
                self._checked_keys.add(ent["script_path"])
            else:
                self._checked_keys.discard(ent["script_path"])
            self._update_selected_counts()

    def _on_table_context_menu(self, pos):
        row = self.table.rowAt(pos.y())
        if not (0 <= row < len(self._visible_entries)):
            return
        ent = self._visible_entries[row]
        menu = QtWidgets.QMenu(self)
        # Level 2 menu: right-click submenu to choose version
        vers = ent.get("all_versions") or [ent]
        ver_menu = menu.addMenu("Select Version (%s)" % (ent.get("version_label") or "-"))
        for idx_v, v_ent in enumerate(vers):
            dlbl = (v_ent.get("disk_status") or {}).get("label", "")
            tag = " (Latest)" if idx_v == 0 else ""
            act_v = ver_menu.addAction("%s%s — %s" % (v_ent.get("version_label") or "-", tag, dlbl))
            act_v.setCheckable(True)
            act_v.setChecked(v_ent["script_path"] == ent["script_path"])
            act_v.triggered.connect(lambda _chk=False, rr=row, ve=v_ent: self._switch_row_version(rr, ve))
        menu.addSeparator()
        act_insp = menu.addAction("Inspect .nk Details")
        act_chk = menu.addAction("Toggle Check")
        act_script_dir = menu.addAction("Open Script Folder")
        act_out_dir = menu.addAction("Open Output Folder")
        chosen = menu.exec(self.table.viewport().mapToGlobal(pos))
        if chosen == act_insp:
            self._inspect_entries_async([ent])
        elif chosen == act_chk:
            it = self.table.item(row, 0)
            if it:
                it.setCheckState(QtCore.Qt.Unchecked if it.checkState() == QtCore.Qt.Checked else QtCore.Qt.Checked)
        elif chosen == act_script_dir:
            self._open_folder(os.path.dirname(ent.get("script_path", "")))
        elif chosen == act_out_dir:
            writes = ent.get("write_nodes") or []
            w_idx = min(max(0, int(ent.get("selected_write_idx") or 0)), max(0, len(writes) - 1))
            if writes:
                self._open_folder(os.path.dirname((writes[w_idx].get("output") or "").replace("\\", "/")))

    @staticmethod
    def _open_folder(folder):
        if folder and os.path.isdir(folder):
            if os.name == "nt":
                os.startfile(folder)
            else:
                subprocess.Popen(["open" if sys.platform == "darwin" else "xdg-open", folder])

    def _quick_select(self, mode):
        self._table_populating = True
        try:
            for r, ent in enumerate(self._visible_entries):
                dst = (ent.get("disk_status") or {}).get("status", "")
                if mode == "all":
                    chk = True
                elif mode == "none":
                    chk = False
                elif mode == "unrendered":
                    chk = dst in ("unrendered", "partial")
                elif mode == "outdated":
                    chk = dst == "outdated"
                else:
                    chk = False
                if chk:
                    self._checked_keys.add(ent["script_path"])
                else:
                    self._checked_keys.discard(ent["script_path"])
                it = self.table.item(r, 0)
                if it:
                    it.setCheckState(QtCore.Qt.Checked if chk else QtCore.Qt.Unchecked)
        finally:
            self._table_populating = False
        self._update_selected_counts()

    def _on_paste_shot_list(self):
        text, ok = QtWidgets.QInputDialog.getMultiLineText(
            self, "Paste Shot List — RENDER+",
            "Paste shot names or .nk paths (one per line or comma-separated):",
        )
        if not ok or not text.strip():
            return
        self._check_by_shot_tokens(text)

    def _on_kitsu_filter(self):
        dlg = KitsuFilterDialog(self.settings, parent=self)
        if dlg.exec() != QtWidgets.QDialog.Accepted or not dlg.matched_shot_names:
            return
        self._check_by_shot_tokens("\n".join(dlg.matched_shot_names))

    def _check_by_shot_tokens(self, raw_text):
        if not self._raw_entries:
            QtWidgets.QMessageBox.information(self, "Batch Shot Scanner", "Scan a folder first.")
            return
        matched = trender_batch_scan.match_shot_list(self._visible_entries or self._raw_entries, raw_text)
        if not matched:
            QtWidgets.QMessageBox.information(self, "Batch Shot Scanner", "No scanned .nk shots matched.")
            return
        self._table_populating = True
        try:
            for r, ent in enumerate(self._visible_entries):
                hit = ent["script_path"] in matched
                if hit:
                    self._checked_keys.add(ent["script_path"])
                    it = self.table.item(r, 0)
                    if it:
                        it.setCheckState(QtCore.Qt.Checked)
        finally:
            self._table_populating = False
        self._update_selected_counts()
        self.l_scan_status.setText("Matched & checked %d shot(s)." % len(matched))

    def _update_selected_counts(self):
        n = sum(1 for ent in self._visible_entries if ent["script_path"] in self._checked_keys)
        self.l_count.setText("Selected: %d of %d" % (n, len(self._visible_entries)))
        self.b_add_queue.setText("Add to Queue (%d)" % n)
        self.b_add_render.setText("Add && Render Now (%d)" % n)
        self.b_add_farm.setText("Add && Render on Farm (%d)" % n)
        for b in (self.b_add_queue, self.b_add_render, self.b_add_farm):
            b.setEnabled(n > 0)

    def _on_load_preset(self):
        presets = trender_api.load_presets()
        p = presets.get(self.c_preset.currentText())
        if not p:
            return
        self.c_nukex.setChecked(bool(p.get("use_nukex", False)))
        self.c_gpu.setChecked(bool(p.get("use_gpu", True)))
        self.c_local_cache.setChecked(bool(p.get("use_local_file_cache", True)))
        self.c_proxy.setChecked(bool(p.get("proxy_mode", False)))
        self.c_auto_loc.setChecked(bool(p.get("auto_update_localization", False)))
        self.s_step.setValue(int(p.get("frame_step", 1) or 1))

    @staticmethod
    def _parse_range_str(text, default_f1, default_f2):
        parts = [p.strip() for p in str(text or "").replace(":", "-").split("-") if p.strip()]
        try:
            if len(parts) >= 2:
                return int(parts[0]), int(parts[-1])
            if len(parts) == 1:
                v = int(parts[0])
                return v, v
        except ValueError:
            pass
        return int(default_f1), int(default_f2)

    def _on_inspect_selected(self):
        targets = [ent for ent in self._visible_entries if ent["script_path"] in self._checked_keys]
        if not targets:
            QtWidgets.QMessageBox.information(self, "Inspect Selected", "Check one or more shots first.")
            return
        self._inspect_entries_async(targets)

    def _inspect_entries_async(self, target_entries):
        to_inspect = list(target_entries or [])
        if not to_inspect:
            return
        self.b_inspect_sel.setEnabled(False)
        self.l_scan_status.setText("Inspecting %d selected script(s)..." % len(to_inspect))

        def _work():
            trender_batch_scan.hydrate_entries_parallel(
                to_inspect,
                progress_cb=lambda i, n, fn: self._scanProgress.emit(i, n, fn),
            )
            folder = self.c_root.currentText().strip()
            if folder and os.path.isdir(folder) and self._raw_entries:
                try:
                    trender_batch_scan.save_scan_cache_csv(folder, self._raw_entries)
                except Exception:
                    pass
            self._inspectFinished.emit("Inspected %d selected script(s)." % len(to_inspect))

        threading.Thread(target=_work, daemon=True).start()

    @QtCore.Slot(str)
    def _on_inspect_finished(self, msg):
        self.b_inspect_sel.setEnabled(True)
        self._rebuild_table()
        self.l_scan_status.setText(msg)

    def _accept_with(self, action):
        self.action = action
        self.skip_existing = self.c_skip_existing.isChecked()
        selected_rows = [(r, ent) for r, ent in enumerate(self._visible_entries) if ent["script_path"] in self._checked_keys]
        need_hydrate = [ent for _r, ent in selected_rows if not ent.get("parsed")]
        if need_hydrate:
            self.l_scan_status.setText("Parsing %d selected .nk script(s)..." % len(need_hydrate))
            QtWidgets.QApplication.processEvents()
            trender_batch_scan.hydrate_entries_parallel(need_hydrate)
            folder = self.c_root.currentText().strip()
            if folder and os.path.isdir(folder) and self._raw_entries:
                try:
                    trender_batch_scan.save_scan_cache_csv(folder, self._raw_entries)
                except Exception:
                    pass

        created = []
        skipped_dup = 0
        extra = {
            "use_nukex": self.c_nukex.isChecked(),
            "use_gpu": self.c_gpu.isChecked(),
            "gpu_index": int(self.settings.get("gpu_index", 0) or 0),
            "use_local_file_cache": self.c_local_cache.isChecked(),
            "proxy_mode": self.c_proxy.isChecked(),
            "auto_update_localization": self.c_auto_loc.isChecked(),
            "slate": self.c_slate.isChecked(),
            "frame_step": int(self.s_step.value()),
        }
        pass_env = self.settings.get("pass_env", [])
        nuke_exe = self.settings.get("nuke_exe", "")

        for r, ent in selected_rows:
            writes = ent.get("write_nodes") or []
            if not writes:
                continue
            w_idx = min(max(0, int(ent.get("selected_write_idx") or 0)), len(writes) - 1)
            w = writes[w_idx]
            out_norm = os.path.normcase((w.get("output") or "").strip().replace("\\", "/"))
            if self.skip_existing and out_norm and out_norm in self.existing_outputs:
                skipped_dup += 1
                continue
            rng_it = self.table.item(r, 5)
            rng_txt = rng_it.text().strip() if rng_it else ""
            if not rng_txt or rng_txt.lower() == "auto":
                f1 = int(ent.get("first_frame") or 1)
                f2 = int(ent.get("last_frame") or 100)
            else:
                f1, f2 = self._parse_range_str(rng_txt, ent.get("first_frame") or 1, ent.get("last_frame") or 100)
            jp = trender_nk_parser.build_job_from_write(
                script_path=ent["script_path"],
                write_info=w,
                first_frame=f1,
                last_frame=f2,
                fps=ent.get("fps", 24.0),
                format_text=ent.get("format", ""),
                nuke_exe=nuke_exe,
                extra_options=dict(extra),
                pass_env_prefixes=pass_env,
            )
            created.append(jp)
            if out_norm:
                self.existing_outputs.add(out_norm)
        if not created and skipped_dup:
            QtWidgets.QMessageBox.information(
                self, "Batch Shot Scanner",
                "%d selected shot(s) skipped because they are already in Queue." % skipped_dup,
            )
            return
        self.created_job_paths = created
        self._cancel_event.set()
        self.accept()

    def reject(self):
        self._cancel_event.set()
        super().reject()

    def closeEvent(self, event):
        self._cancel_event.set()
        super().closeEvent(event)


class WriteMismatchDialog(QtWidgets.QDialog):
    """Warn when a Write node output path points to the wrong shot or old version, with 1-click Auto-Fix."""

    def __init__(self, mismatches, parent=None):
        super().__init__(parent)
        self.mismatches = list(mismatches or [])
        self.choice = "cancel"
        self.patch_original_nk = False
        self.setWindowTitle("Write Output Mismatch Detected — RENDER+")
        self.setMinimumSize(860, 360)
        self._build()

    def _build(self):
        lay = QtWidgets.QVBoxLayout(self)
        lay.setSpacing(10)

        head = QtWidgets.QLabel(
            "<b>⚠ Warning: Write node output does not match the .nk script shot / version!</b><br>"
            "Rendering as-is may overwrite another shot's frames and send the wrong shot to Kitsu."
        )
        head.setStyleSheet("color: #ff9f80;")
        head.setWordWrap(True)
        lay.addWidget(head)

        self.table = QtWidgets.QTableWidget(len(self.mismatches), 4)
        self.table.setHorizontalHeaderLabels(["Shot / Write", "Issue", "Current Write Path", "Suggested Fixed Path"])
        self.table.verticalHeader().hide()
        self.table.setEditTriggers(QtWidgets.QAbstractItemView.NoEditTriggers)
        self.table.setSelectionBehavior(QtWidgets.QAbstractItemView.SelectRows)
        hdr = self.table.horizontalHeader()
        hdr.setSectionResizeMode(0, QtWidgets.QHeaderView.ResizeToContents)
        hdr.setSectionResizeMode(1, QtWidgets.QHeaderView.ResizeToContents)
        hdr.setSectionResizeMode(2, QtWidgets.QHeaderView.Stretch)
        hdr.setSectionResizeMode(3, QtWidgets.QHeaderView.Stretch)

        for r, mm in enumerate(self.mismatches):
            label = "%s (%s)" % (mm.get("engine_name") or mm.get("script_shot") or "Shot", mm.get("write_name", "Write"))
            it0 = QtWidgets.QTableWidgetItem(label)
            is_shot = mm.get("kind") == "shot_mismatch"
            issue = (
                "WRONG SHOT (%s != %s)" % (mm.get("output_shot"), mm.get("script_shot"))
                if is_shot else
                "WRONG VERSION (%s != %s)" % (mm.get("output_ver"), mm.get("script_ver"))
            )
            it1 = QtWidgets.QTableWidgetItem(issue)
            it1.setForeground(QtGui.QBrush(QtGui.QColor("#ff5c5c" if is_shot else "#f59f38")))
            it2 = QtWidgets.QTableWidgetItem(mm.get("output_path", ""))
            it3 = QtWidgets.QTableWidgetItem(mm.get("suggested_path", ""))
            it3.setForeground(QtGui.QBrush(QtGui.QColor("#58c472")))
            for c, it in enumerate((it0, it1, it2, it3)):
                self.table.setItem(r, c, it)
        lay.addWidget(self.table, 1)

        self.chk_patch_nk = QtWidgets.QCheckBox("Also update Write path in original .nk file (saves .autofix_bak backup)")
        self.chk_patch_nk.setChecked(False)
        lay.addWidget(self.chk_patch_nk)

        row = QtWidgets.QHBoxLayout()
        row.addStretch(1)
        self.b_cancel = QtWidgets.QPushButton("Cancel")
        self.b_anyway = QtWidgets.QPushButton("Render Anyway")
        self.b_fix = QtWidgets.QPushButton("Auto-Fix && Render")
        self.b_fix.setStyleSheet("font-weight: bold; background: #e8922f; color: #111111; padding: 6px 14px;")
        self.b_fix.setDefault(True)
        self.b_cancel.clicked.connect(lambda: self._pick("cancel"))
        self.b_anyway.clicked.connect(lambda: self._pick("anyway"))
        self.b_fix.clicked.connect(lambda: self._pick("fix"))
        for b in (self.b_cancel, self.b_anyway, self.b_fix):
            row.addWidget(b)
        lay.addLayout(row)

    def _pick(self, ch):
        self.choice = ch
        self.patch_original_nk = self.chk_patch_nk.isChecked()
        if ch == "cancel":
            self.reject()
        else:
            self.accept()


