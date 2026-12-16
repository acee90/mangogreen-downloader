#!/usr/bin/env python3
"""Lightweight Ubuntu GNOME system tray indicator for MeTube."""

import json
import os
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request

import gi

gi.require_version('Gtk', '3.0')
from gi.repository import GLib, Gtk

Indicator = None
for ns in ('AyatanaAppIndicator3', 'AppIndicator3'):
    try:
        gi.require_version(ns, '0.1')
        Indicator = __import__(f'gi.repository.{ns}', fromlist=[ns])
        break
    except (ValueError, ImportError):
        continue

if Indicator is None:
    sys.stderr.write(
        'Error: AyatanaAppIndicator3 or AppIndicator3 is required.\n'
        'Install on Ubuntu with: sudo apt install -y gir1.2-ayatanaappindicator3-0.1\n'
    )
    sys.exit(1)

METUBE_URL = os.environ.get('METUBE_URL', 'http://127.0.0.1:8081').rstrip('/')
DOWNLOAD_DIR = os.environ.get('DOWNLOAD_DIR', os.path.expanduser('~/Downloads/metube'))
POLL_INTERVAL_SEC = float(os.environ.get('METUBE_TRAY_POLL', '2.0'))
APP_ID = 'metube-tray'
REPO_ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
RUST_BIN = os.path.join(REPO_ROOT, 'rust-engine', 'target', 'release', 'metube-rust-engine')


def is_engine_alive():
    try:
        req = urllib.request.Request(f'{METUBE_URL}/version', method='GET')
        with urllib.request.urlopen(req, timeout=1.0) as resp:
            return resp.status == 200
    except Exception:
        return False


def ensure_engine_running():
    if is_engine_alive() or not os.path.isfile(RUST_BIN):
        return
    env = os.environ.copy()
    env.setdefault('HOST', '127.0.0.1')
    env.setdefault('PORT', '8081')
    env.setdefault('DOWNLOAD_DIR', DOWNLOAD_DIR)
    env.setdefault('STATE_DIR', os.path.join(DOWNLOAD_DIR, '.metube'))
    env.setdefault('CORS_ALLOWED_ORIGINS', '*')
    os.makedirs(env['DOWNLOAD_DIR'], exist_ok=True)
    os.makedirs(env['STATE_DIR'], exist_ok=True)
    with open('/tmp/metube-engine.log', 'ab') as log_f:
        subprocess.Popen(
            [RUST_BIN],
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=log_f,
            stderr=log_f,
            start_new_session=True,
        )


def stop_background_engine():
    for pattern in ('metube-rust-engine', 'app/main.py'):
        subprocess.run(['pkill', '-TERM', '-f', pattern], check=False)


def get_current_download_dir():
    try:
        req = urllib.request.Request(f'{METUBE_URL}/settings', method='GET')
        with urllib.request.urlopen(req, timeout=1.5) as resp:
            data = json.loads(resp.read().decode('utf-8'))
            if isinstance(data.get('download_dir'), str) and data['download_dir'].strip():
                return data['download_dir']
    except Exception:
        pass
    return DOWNLOAD_DIR


def format_bytes(num):
    if not isinstance(num, (int, float)) or num <= 0:
        return ''
    units = ('B', 'KB', 'MB', 'GB', 'TB')
    val = float(num)
    idx = 0
    while val >= 1024 and idx < len(units) - 1:
        val /= 1024.0
        idx += 1
    return f'{int(val)} {units[idx]}' if idx == 0 else f'{val:.1f} {units[idx]}'


def format_eta(seconds):
    if not isinstance(seconds, (int, float)) or seconds <= 0:
        return ''
    total = int(seconds)
    hrs, rem = divmod(total, 3600)
    mins, secs = divmod(rem, 60)
    if hrs > 0:
        return f'{hrs}:{mins:02d}:{secs:02d}'
    return f'{mins}:{secs:02d}'


def truncate(text, limit=42):
    text = (text or '').strip()
    if len(text) <= limit:
        return text
    return text[: limit - 1] + '…'


def fetch_history():
    req = urllib.request.Request(f'{METUBE_URL}/history', method='GET')
    with urllib.request.urlopen(req, timeout=2.5) as resp:
        return json.loads(resp.read().decode('utf-8'))


def clear_done_items(urls):
    if not urls:
        return
    body = json.dumps({'ids': urls, 'where': 'done', 'delete_files': False}).encode('utf-8')
    req = urllib.request.Request(
        f'{METUBE_URL}/delete',
        data=body,
        headers={'Content-Type': 'application/json'},
        method='POST',
    )
    with urllib.request.urlopen(req, timeout=3.0) as resp:
        resp.read()


class MeTubeTray:
    def __init__(self):
        icon_path = os.path.join(
            os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
            'extension-firefox',
            'icon.svg',
        )
        icon_name = icon_path if os.path.exists(icon_path) else 'folder-download-symbolic'
        self.indicator = Indicator.Indicator.new(
            APP_ID,
            icon_name,
            Indicator.IndicatorCategory.APPLICATION_STATUS,
        )
        self.indicator.set_status(Indicator.IndicatorStatus.ACTIVE)
        self.indicator.set_label('MeTube', '')

        self._stop_event = threading.Event()
        self._last_snapshot = None
        self.rebuild_menu(online=False, data=None)

        self._thread = threading.Thread(target=self._poll_loop, daemon=True)
        self._thread.start()

    def _poll_loop(self):
        while not self._stop_event.is_set():
            try:
                data = fetch_history()
                snapshot = (True, json.dumps(data, sort_keys=True))
                if snapshot != self._last_snapshot:
                    self._last_snapshot = snapshot
                    GLib.idle_add(self.rebuild_menu, True, data)
            except (urllib.error.URLError, TimeoutError, json.JSONDecodeError, OSError):
                snapshot = (False, None)
                if snapshot != self._last_snapshot:
                    self._last_snapshot = snapshot
                    GLib.idle_add(self.rebuild_menu, False, None)
            self._stop_event.wait(POLL_INTERVAL_SEC)

    def _add_label_item(self, menu, text):
        item = Gtk.MenuItem(label=text)
        item.set_sensitive(False)
        menu.append(item)
        return item

    def rebuild_menu(self, online, data):
        menu = Gtk.Menu()

        if not online or data is None:
            self.indicator.set_label('MeTube (오프라인)', '')
            self._add_label_item(menu, f'MeTube 미연결 ({METUBE_URL})')
        else:
            queue = data.get('queue') or []
            pending = data.get('pending') or []
            done = data.get('done') or []

            if queue:
                first_pct = queue[0].get('percent')
                if isinstance(first_pct, (int, float)):
                    self.indicator.set_label(f'↓ {len(queue)} ({first_pct:.0f}%)', '')
                else:
                    self.indicator.set_label(f'↓ {len(queue)}', '')
                self._add_label_item(menu, f'다운로드 중 ({len(queue)}개)')
                for entry in queue[:5]:
                    title = truncate(entry.get('title') or entry.get('filename') or entry.get('url'))
                    pct = entry.get('percent')
                    speed = format_bytes(entry.get('speed'))
                    eta = format_eta(entry.get('eta'))
                    parts = []
                    if isinstance(pct, (int, float)):
                        parts.append(f'{pct:.1f}%')
                    if speed:
                        parts.append(f'{speed}/s')
                    if eta:
                        parts.append(f'남은시간 {eta}')
                    detail = ' · '.join(parts) if parts else (entry.get('status') or '진행 중')
                    self._add_label_item(menu, f'  ▶ {title} ({detail})')
                if len(queue) > 5:
                    self._add_label_item(menu, f'  … 외 {len(queue) - 5}개')
            else:
                self.indicator.set_label('MeTube', '')
                self._add_label_item(menu, '진행 중인 다운로드 없음')

            if pending:
                self._add_label_item(menu, f'대기 중: {len(pending)}개')

            if done:
                err_count = sum(1 for x in done if x.get('status') == 'error' or x.get('error'))
                ok_count = len(done) - err_count
                summary = f'완료: {ok_count}개' + (f' · 오류: {err_count}개' if err_count else '')
                self._add_label_item(menu, summary)
                clear_item = Gtk.MenuItem(label='완료 목록 비우기')
                done_urls = [x.get('url') for x in done if x.get('url')]
                clear_item.connect('activate', lambda _w: threading.Thread(
                    target=clear_done_items, args=(done_urls,), daemon=True
                ).start())
                menu.append(clear_item)

        menu.append(Gtk.SeparatorMenuItem())

        open_ui = Gtk.MenuItem(label='MeTube 웹 UI 열기')
        open_ui.connect('activate', lambda _w: subprocess.Popen(['xdg-open', METUBE_URL]))
        menu.append(open_ui)

        open_dir = Gtk.MenuItem(label='다운로드 폴더 열기')
        open_dir.connect('activate', lambda _w: subprocess.Popen(['xdg-open', get_current_download_dir()]))
        menu.append(open_dir)

        menu.append(Gtk.SeparatorMenuItem())

        quit_item = Gtk.MenuItem(label='종료 (백그라운드 포함)')
        quit_item.connect('activate', self.quit)
        menu.append(quit_item)

        menu.show_all()
        self.indicator.set_menu(menu)
        return False

    def quit(self, _widget=None):
        self._stop_event.set()
        stop_background_engine()
        Gtk.main_quit()


def main():
    ensure_engine_running()
    MeTubeTray()
    Gtk.main()


if __name__ == '__main__':
    main()
