"""Keep a desktop engine alive until its last unit of work has finished."""

import asyncio
from contextlib import ExitStack
import socket

from aiohttp import web


class DesktopLifetime:
    def __init__(self, app, prefix, has_work, should_auto_shutdown, notify, control_path, idle_seconds):
        self.has_work = has_work
        self.should_auto_shutdown = should_auto_shutdown
        self.notify = notify
        self.control_path = control_path
        self.idle_seconds = idle_seconds
        self.passive_paths = {prefix + "history", prefix + "version"}
        self.socketio_path = prefix + "socket.io/"
        self.requests = set()
        self.action = None
        self.stopping = False
        app.middlewares.append(self.track_request)
        app.cleanup_ctx.append(self.monitor)

    @web.middleware
    async def track_request(self, request, handler):
        if self.stopping:
            raise web.HTTPServiceUnavailable(text="Engine is going to sleep", headers={"Retry-After": "1"})
        passive = (request.method in ("GET", "HEAD") and request.path in self.passive_paths
                   and request.query.get("wake") != "1")
        if not passive and request.method != "OPTIONS" and request.path != self.socketio_path:
            # aiohttp's handler task includes sending the response (also for a
            # large FileResponse), and completes before the next keep-alive request.
            task = asyncio.current_task()
            self.requests.add(task)
            task.add_done_callback(self.request_finished)
        return await handler(request)

    def request_finished(self, task):
        self.requests.discard(task)
        self.last_busy = self.loop.time()

    def check_idle(self):
        now = self.loop.time()
        if self.requests or self.has_work():
            self.last_busy = now
        elif now - self.last_busy >= self.idle_seconds and (self.action or self.should_auto_shutdown()):
            self.stopping = True
            self.notify("STOPPING=1\nSTATUS=작업 완료 · 엔진 종료 중")
            raise web.GracefulExit()
        self.timer = self.loop.call_later(min(1, self.idle_seconds), self.check_idle)

    def receive_control(self):
        command = self.control.recv(16)
        if command in (b"stop", b"restart"):
            self.request_action(command.decode())

    def request_action(self, action):
        self.action = action
        label = "다시 시작" if action == "restart" else "종료"
        self.notify(f"STATUS=대기열 완료 후 {label}")

    async def monitor(self, _app):
        self.loop = asyncio.get_running_loop()
        self.last_busy = self.loop.time()
        with ExitStack() as cleanup:
            if self.control_path:
                self.control_path.unlink(missing_ok=True)
                self.control = cleanup.enter_context(socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM))
                self.control.setblocking(False)
                self.control.bind(str(self.control_path))
                cleanup.callback(self.control_path.unlink, missing_ok=True)
                self.loop.add_reader(self.control, self.receive_control)
                cleanup.callback(self.loop.remove_reader, self.control)
            self.timer = self.loop.call_later(min(1, self.idle_seconds), self.check_idle)
            try:
                yield
            finally:
                self.timer.cancel()
