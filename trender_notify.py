# -*- coding: utf-8 -*-
"""Remote Notifications (Telegram / Discord) & Mobile Web Monitor for TRender+."""

import html
import json
import os
import socket
import threading
import time
import urllib.request
from http.server import BaseHTTPRequestHandler, HTTPServer
from socketserver import ThreadingMixIn


def send_telegram_message(bot_token, chat_id, text, photo_path=""):
    """Send a Telegram text message (or photo with caption) via Bot API."""
    tok = str(bot_token or "").strip()
    cid = str(chat_id or "").strip()
    if not tok or not cid:
        return False, "Missing Telegram token or chat_id"
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    if photo_path and os.path.isfile(photo_path):
        boundary = "----TRDTelegram%d" % int(time.time() * 1000)
        with open(photo_path, "rb") as fh:
            img_bytes = fh.read()
        fname = os.path.basename(photo_path)
        body = (
            ("--%s\r\nContent-Disposition: form-data; name=\"chat_id\"\r\n\r\n%s\r\n" % (boundary, cid)).encode("utf-8")
            + ("--%s\r\nContent-Disposition: form-data; name=\"caption\"\r\n\r\n%s\r\n" % (boundary, text[:1024])).encode("utf-8")
            + ("--%s\r\nContent-Disposition: form-data; name=\"photo\"; filename=\"%s\"\r\nContent-Type: image/png\r\n\r\n" % (boundary, fname)).encode("utf-8")
            + img_bytes
            + ("\r\n--%s--\r\n" % boundary).encode("utf-8")
        )
        req = urllib.request.Request(
            "https://api.telegram.org/bot%s/sendPhoto" % tok,
            data=body,
            headers={"Content-Type": "multipart/form-data; boundary=%s" % boundary},
            method="POST",
        )
    else:
        payload = json.dumps({"chat_id": cid, "text": text}).encode("utf-8")
        req = urllib.request.Request(
            "https://api.telegram.org/bot%s/sendMessage" % tok,
            data=payload,
            headers={"Content-Type": "application/json"},
            method="POST",
        )
    try:
        with opener.open(req, timeout=10) as resp:
            return 200 <= resp.status < 300, "ok"
    except Exception as exc:
        return False, str(exc)


def send_discord_webhook(webhook_url, text):
    """Send a Discord webhook message."""
    url = str(webhook_url or "").strip()
    if not url:
        return False, "Missing Discord webhook URL"
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    payload = json.dumps({"content": text[:2000]}).encode("utf-8")
    req = urllib.request.Request(url, data=payload, headers={"Content-Type": "application/json", "User-Agent": "TRenderPlus/1.22"}, method="POST")
    try:
        with opener.open(req, timeout=10) as resp:
            return 200 <= resp.status < 300, "ok"
    except Exception as exc:
        return False, str(exc)


def notify_all(settings, text, photo_path=""):
    cfg = settings or {}
    tg_tok = str(cfg.get("telegram_bot_token") or "").strip()
    tg_chat = str(cfg.get("telegram_chat_id") or "").strip()
    dc_url = str(cfg.get("discord_webhook_url") or "").strip()
    if not ((tg_tok and tg_chat) or dc_url):
        return

    def _bg():
        if tg_tok and tg_chat:
            send_telegram_message(tg_tok, tg_chat, text, photo_path=photo_path)
        if dc_url:
            send_discord_webhook(dc_url, text)

    threading.Thread(target=_bg, daemon=True).start()


def local_lan_ip():
    try:
        s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        s.connect(("8.8.8.8", 80))
        ip = s.getsockname()[0]
        s.close()
        return ip
    except Exception:
        return "127.0.0.1"


class _ThreadingHTTPServer(ThreadingMixIn, HTTPServer):
    daemon_threads = True
    allow_reuse_address = True


class WebMonitorServer(object):
    """Lightweight Mobile Web Dashboard for monitoring & Pause/Resume/Stop over LAN."""

    def __init__(self, get_status_fn, on_action_fn=None, host="0.0.0.0", port=8788):
        self.get_status_fn = get_status_fn
        self.on_action_fn = on_action_fn
        self.host = host
        self.port = int(port)
        self._server = None

    def start(self):
        mon = self

        class _Handler(BaseHTTPRequestHandler):
            def log_message(self, format, *args):
                return

            def _send_bytes(self, code, ctype, raw):
                self.send_response(code)
                self.send_header("Content-Type", ctype)
                self.send_header("Content-Length", str(len(raw)))
                self.end_headers()
                self.wfile.write(raw)

            def do_GET(self):
                if self.path == "/api/status":
                    raw = json.dumps(mon.get_status_fn(), ensure_ascii=False).encode("utf-8")
                    return self._send_bytes(200, "application/json; charset=utf-8", raw)
                if self.path == "/" or self.path.startswith("/?"):
                    st = mon.get_status_fn()
                    rows_html = []
                    for j in st.get("jobs", []):
                        rows_html.append(
                            "<div class='card'><b>%s</b> — <span>%s</span> (%d / %d)</div>"
                            % (html.escape(str(j.get("name", ""))), html.escape(str(j.get("state", ""))), int(j.get("done", 0)), int(j.get("total", 0)))
                        )
                    page = (
                        "<!doctype html><html><head><meta charset='utf-8'>"
                        "<meta name='viewport' content='width=device-width,initial-scale=1'>"
                        "<meta http-equiv='refresh' content='3'>"
                        "<title>TRender+ Monitor</title>"
                        "<style>body{font-family:sans-serif;background:#16171a;color:#eee;padding:16px}"
                        ".card{background:#23252a;padding:12px;margin:8px 0;border-radius:6px;border-left:4px solid #e09643}"
                        "button{padding:10px 16px;margin-right:8px;border:0;border-radius:4px;font-weight:bold;cursor:pointer}</style></head><body>"
                        "<h2>TRender+ Mobile Monitor</h2>"
                        "<p>CPU: %.0f%% | RAM: %.0f%% | GPU: %.0f%%</p>"
                        "<div><form method='post' action='/api/action?cmd=pause' style='display:inline'><button>Pause</button></form>"
                        "<form method='post' action='/api/action?cmd=resume' style='display:inline'><button>Resume</button></form>"
                        "<form method='post' action='/api/action?cmd=stop' style='display:inline'><button style='background:#b84339;color:#fff'>Stop</button></form></div>"
                        "%s</body></html>"
                    ) % (st.get("cpu", 0), st.get("ram", 0), st.get("gpu", 0), "".join(rows_html) or "<p>Queue empty.</p>")
                    return self._send_bytes(200, "text/html; charset=utf-8", page.encode("utf-8"))
                return self._send_bytes(404, "text/plain", b"Not Found")

            def do_POST(self):
                if self.path.startswith("/api/action"):
                    cmd = self.path.split("cmd=")[-1].split("&")[0] if "cmd=" in self.path else ""
                    if mon.on_action_fn and cmd in ("pause", "resume", "stop"):
                        mon.on_action_fn(cmd)
                    self.send_response(303)
                    self.send_header("Location", "/")
                    self.end_headers()
                    return
                return self._send_bytes(404, "text/plain", b"Not Found")

        self._server = _ThreadingHTTPServer((self.host, self.port), _Handler)
        self.port = self._server.server_address[1]
        threading.Thread(target=self._server.serve_forever, daemon=True).start()
        return self.port

    def stop(self):
        if self._server:
            try:
                self._server.shutdown()
                self._server.server_close()
            except Exception:
                pass
            self._server = None
