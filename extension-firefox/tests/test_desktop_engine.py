"""Exercise the desktop service with a private queue, port and settings directory."""

from http.client import HTTPConnection
import json
import os
from pathlib import Path
import socket
import struct
import subprocess
import sys
import time

import pytest

from state_store import AtomicJsonStore


ENGINE = Path(__file__).resolve().parents[1] / "desktop" / "engine.py"


def native_message(env, message):
    body = json.dumps(message).encode()
    result = subprocess.run([str(ENGINE.with_name("native_host.py"))],
                            input=struct.pack("=I", len(body)) + body, env=env, check=True, capture_output=True)
    size, = struct.unpack("=I", result.stdout[:4])
    assert size == len(result.stdout) - 4
    return json.loads(result.stdout[4:])


def test_native_settings_migrate_and_preserve_each_other(tmp_path):
    env = {**os.environ, "XDG_CONFIG_HOME": str(tmp_path)}
    store = AtomicJsonStore(str(tmp_path / "metube-desktop/settings.json"), kind="desktop")
    store.save({"max_concurrent_downloads": 4})
    assert native_message(env, {"action": "getSettings"})["settings"] == {
        "max_concurrent_downloads": 4, "auto_shutdown": True,
    }
    assert native_message(env, {"action": "setSetting", "key": "auto_shutdown", "value": False})["ok"]
    result = native_message(env, {"action": "setSetting", "key": "max_concurrent_downloads", "value": 3})
    assert result["settings"] == {"max_concurrent_downloads": 3, "auto_shutdown": False}
    for key, value in [("auto_shutdown", "false"), ("max_concurrent_downloads", True), ("max_concurrent_downloads", 0)]:
        assert not native_message(env, {"action": "setSetting", "key": key, "value": value})["ok"]
    assert native_message(env, {"action": "getSettings"})["settings"] == result["settings"]


def test_waits_for_the_listener_before_restoring_or_serving(tmp_path):
    ui = tmp_path / "ui/dist/metube/browser"
    ui.mkdir(parents=True)
    downloads = tmp_path / "downloads"
    config = tmp_path / "config"
    with socket.create_server(("127.0.0.1", 0)) as previous, \
         socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as notifications:
        port = previous.getsockname()[1]
        notification_path = str(tmp_path / "notify.sock")
        notifications.bind(notification_path)
        notifications.settimeout(15)
        env = {
            **os.environ, "BASE_DIR": str(tmp_path), "DOWNLOAD_DIR": str(downloads),
            "STATE_DIR": str(downloads / ".metube"), "PORT": str(port),
            "XDG_CONFIG_HOME": str(config), "NOTIFY_SOCKET": notification_path,
        }
        proc = subprocess.Popen([sys.executable, str(ENGINE)], env=env)
        try:
            assert str(port).encode() in notifications.recv(1024)
            assert not downloads.exists()
            # A selection made in the tray during handover applies on start.
            store = AtomicJsonStore(str(config / "metube-desktop/settings.json"), kind="desktop")
            store.save({"max_concurrent_downloads": 3})
            previous.close()
            ready = notifications.recv(1024).decode()
            assert "READY=1" in ready and "최대 3개" in ready
            connection = HTTPConnection("127.0.0.1", port, timeout=5)
            try:
                connection.request("GET", "/version")
                response = connection.getresponse()
                assert response.status == 200
                assert "yt-dlp" in json.load(response)
            finally:
                connection.close()
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()


@pytest.mark.parametrize(("command", "exit_code"), [(None, 0), (b"restart", 75), (b"quit", 0)])
def test_quit_and_idle_handle_incoming_work_differently(tmp_path, command, exit_code):
    (tmp_path / "ui/dist/metube/browser").mkdir(parents=True)
    with socket.create_server(("127.0.0.1", 0)) as reservation:
        port = reservation.getsockname()[1]
    with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as notices:
        notices.bind(str(tmp_path / "notify"))
        notices.settimeout(10)
        env = {
            **os.environ, "PORT": str(port), "BASE_DIR": str(tmp_path),
            "DOWNLOAD_DIR": str(tmp_path / "downloads"), "STATE_DIR": str(tmp_path / "state"),
            "XDG_CONFIG_HOME": str(tmp_path), "RUNTIME_DIRECTORY": str(tmp_path),
            "NOTIFY_SOCKET": str(tmp_path / "notify"),
        }
        proc = subprocess.Popen([sys.executable, "-c", "from engine import run; run(idle_seconds=0.5)"],
                                cwd=ENGINE.parent, env=env)
        upload = HTTPConnection("127.0.0.1", port, timeout=3)
        try:
            assert b"READY=1" in notices.recv(1024)
            # A request is being read, but the queue cannot contain it yet.
            upload.putrequest("POST", "/add")
            upload.putheader("Content-Length", "2")
            upload.endheaders(b"{")
            if command == b"quit":
                # systemd sends SIGTERM to the engine when the user clicks Quit.
                proc.terminate()
                assert proc.wait(timeout=5) == 0
                return
            if command == b"restart":
                notices.sendto(command, str(tmp_path / "control.sock"))
            time.sleep(1.1)
            assert proc.poll() is None
            upload.send(b"}")
            assert upload.getresponse().status == 400
            if command is None:
                assert native_message(env, {"action": "setSetting", "key": "auto_shutdown", "value": False})["ok"]
                time.sleep(1.2)
                assert proc.poll() is None
                assert native_message(env, {"action": "setSetting", "key": "auto_shutdown", "value": True})["ok"]
            # Keeping the sidebar open must not postpone the clean exit.
            deadline = time.monotonic() + 5
            while proc.poll() is None and time.monotonic() < deadline:
                poll = HTTPConnection("127.0.0.1", port, timeout=1)
                try:
                    poll.request("GET", "/history")
                    poll.getresponse().read()
                except (ConnectionError, OSError):
                    break
                finally:
                    poll.close()
                time.sleep(0.1)
            assert proc.wait(timeout=2) == exit_code
        finally:
            upload.close()
            if proc.poll() is None:
                proc.kill()
                proc.wait()
