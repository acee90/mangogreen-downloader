"""Run the local MeTube instance under the desktop user's service manager."""

import asyncio
import errno
import os
from pathlib import Path
import socket
import sys
import time

from preferences import ROOT, read_settings


HOST = "127.0.0.1"
CONTROL_SOCKET = "control.sock"
RESTART_EXIT_CODE = 75


def notify_service(message):
    address = os.environ.get("NOTIFY_SOCKET")
    if address:
        if address.startswith("@"):
            address = "\0" + address[1:]
        with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as notifier:
            notifier.sendto(message.encode(), address)


def reserve_port(port):
    # MeTube restores its queue during startup, before aiohttp normally binds.
    # Reserve the listener first so two instances never restore the same work
    # during the handover from the foreground launcher.
    reported = False
    while True:
        try:
            return socket.create_server((HOST, port))
        except OSError as exc:
            if exc.errno != errno.EADDRINUSE:
                raise
            if not reported:
                notify_service(f"STATUS={port}번 포트 사용 중 · 기존 프로그램 종료 대기")
                reported = True
            time.sleep(2)


def run(idle_seconds=15):
    port = int(os.environ.get("PORT", "8081"))
    with reserve_port(port) as listener:
        download_dir = Path(os.environ.setdefault("DOWNLOAD_DIR", str(Path.home() / "Downloads/metube")))
        state_dir = Path(os.environ.setdefault("STATE_DIR", str(download_dir / ".metube")))
        download_dir.mkdir(parents=True, exist_ok=True)
        state_dir.mkdir(parents=True, exist_ok=True)
        os.environ["HOST"] = HOST
        os.environ["MAX_CONCURRENT_DOWNLOADS"] = str(read_settings()["max_concurrent_downloads"])
        os.environ.setdefault("ALLOW_YTDL_OPTIONS_OVERRIDES", "true")
        os.environ.setdefault("BASE_DIR", str(ROOT))

        import bg_tasks
        from lifecycle import DesktopLifetime
        from main import NIGHTLY_RESTART, app, config, dqueue, sio, submgr, run as run_server

        runtime_dir = os.environ.get("RUNTIME_DIRECTORY")
        lifetime = DesktopLifetime(
            app, config.URL_PREFIX,
            lambda: dqueue.has_work() or submgr.checking() or bg_tasks.has_work(),
            lambda: not config.YTDL_NIGHTLY_UPDATE_TIME and not any(s.enabled for s in submgr.list_all())
                    and read_settings()["auto_shutdown"],
            notify_service, Path(runtime_dir) / CONTROL_SOCKET if runtime_dir else None, idle_seconds,
        )
        app[NIGHTLY_RESTART] = lambda: lifetime.request_action("restart")

        async def ready(_app):
            notify_service(f"READY=1\nSTATUS=실행 중 · 동시 다운로드 최대 {config.MAX_CONCURRENT_DOWNLOADS}개")

        async def disconnect_clients(_app):
            if sio.eio.sockets:
                # An open progress view must not hold up Quit or a new wake.
                try:
                    async with asyncio.timeout(2):
                        await asyncio.gather(*(sio.eio.disconnect(sid) for sid in list(sio.eio.sockets)))
                except TimeoutError:
                    pass

        app.on_startup.append(ready)
        app.on_shutdown.append(disconnect_clients)
        run_server(sock=listener, shutdown_timeout=1)
        if lifetime.action == "restart":
            sys.exit(RESTART_EXIT_CODE)


if __name__ == "__main__":
    run()
