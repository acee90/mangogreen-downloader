#!/usr/bin/python3
"""Firefox helper for starting the local service and editing its two preferences."""

import json
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile

from preferences import read_settings, set_setting


NAME = "org.metube.engine"
LENGTH = struct.Struct("=I")


def install():
    directory = Path.home() / ".mozilla/native-messaging-hosts"
    directory.mkdir(parents=True, exist_ok=True)
    manifest = {
        "name": NAME, "description": "MeTube local engine", "type": "stdio",
        "path": str(Path(__file__).resolve()), "allowed_extensions": ["metube-sniffer@local"],
    }
    with tempfile.NamedTemporaryFile(mode="w", dir=directory, delete=False) as output:
        json.dump(manifest, output)
    os.replace(output.name, directory / f"{NAME}.json")


def handle(message):
    if message == {"action": "start"}:
        subprocess.run(["/usr/bin/systemctl", "--user", "start", "metube-engine.service"],
                       check=True, timeout=15, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL)
        return {"ok": True}
    if message == {"action": "getSettings"}:
        return {"ok": True, "settings": read_settings()}
    if isinstance(message, dict) and set(message) == {"action", "key", "value"} and message["action"] == "setSetting":
        return {"ok": True, "settings": set_setting(message["key"], message["value"])}
    raise ValueError("Unknown request")


def respond(source, destination):
    try:
        size, = LENGTH.unpack(source.read(LENGTH.size))
        if not 0 < size <= 256:
            raise ValueError("Invalid message size")
        data = source.read(size)
        if len(data) != size:
            raise ValueError("Incomplete message")
        reply = handle(json.loads(data))
    except (ValueError, struct.error):
        reply = {"ok": False, "error": "지원하지 않는 요청입니다."}
    except (OSError, subprocess.SubprocessError):
        reply = {"ok": False, "error": "MeTube 로컬 엔진 도우미가 요청을 처리하지 못했습니다."}
    body = json.dumps(reply).encode()
    destination.write(LENGTH.pack(len(body)) + body)
    destination.flush()


if __name__ == "__main__":
    if sys.argv[1:] == ["--install"]:
        install()
    else:
        respond(sys.stdin.buffer, sys.stdout.buffer)
