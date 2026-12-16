#!/usr/bin/env python3
"""Firefox Native Messaging host to launch MeTube engine + system tray detached."""

import json
import os
import struct
import subprocess
import sys
import time
import urllib.request

REPO_ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
APP_SCRIPT = os.path.join(REPO_ROOT, 'tray', 'metube_app.sh')
METUBE_URL = os.environ.get('METUBE_URL', 'http://127.0.0.1:8081').rstrip('/')


def read_message():
    raw_len = sys.stdin.buffer.read(4)
    if not raw_len or len(raw_len) < 4:
        return None
    msg_len = struct.unpack('<I', raw_len)[0]
    if msg_len == 0:
        return None
    data = sys.stdin.buffer.read(msg_len)
    return json.loads(data.decode('utf-8'))


def send_message(payload):
    encoded = json.dumps(payload).encode('utf-8')
    sys.stdout.buffer.write(struct.pack('<I', len(encoded)))
    sys.stdout.buffer.write(encoded)
    sys.stdout.buffer.flush()


def is_alive():
    try:
        with urllib.request.urlopen(f'{METUBE_URL}/version', timeout=0.8) as resp:
            return resp.status == 200
    except Exception:
        return False


def ensure_started():
    if not is_alive():
        subprocess.Popen(
            [APP_SCRIPT, '--no-gui'],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            start_new_session=True,
        )
        for _ in range(35):
            if is_alive():
                return True
            time.sleep(0.1)
        return is_alive()
    else:
        subprocess.Popen(
            [APP_SCRIPT, '--no-gui'],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            start_new_session=True,
        )
        return True


def main():
    msg = read_message()
    if not msg:
        return
    action = msg.get('action')
    if action in ('start', 'ensureStarted'):
        ok = ensure_started()
        send_message({'ok': ok})
    else:
        send_message({'ok': False, 'error': f'unknown action: {action}'})


if __name__ == '__main__':
    main()
