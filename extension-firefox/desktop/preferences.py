"""The local engine, tray and Firefox helper share these two user preferences."""

import fcntl
import os
from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "app"))
from state_store import AtomicJsonStore


CONFIG_DIR = Path(os.environ.get("XDG_CONFIG_HOME") or Path.home() / ".config") / "metube-desktop"
SETTINGS_PATH = CONFIG_DIR / "settings.json"
store = AtomicJsonStore(str(SETTINGS_PATH), kind="desktop")


def read_settings():
    saved = store.load() or {}
    limit = saved.get("max_concurrent_downloads")
    return {
        "max_concurrent_downloads": limit if type(limit) is int and limit > 0 else 2,
        "auto_shutdown": saved.get("auto_shutdown") is not False,
    }


def set_setting(key, value):
    if key == "max_concurrent_downloads":
        if type(value) is not int or not 1 <= value <= 5:
            raise ValueError("최대 동시 다운로드는 1~5개 중에서 선택하세요.")
    elif key == "auto_shutdown":
        if type(value) is not bool:
            raise ValueError("자동 종료 설정값이 올바르지 않습니다.")
    else:
        raise ValueError("지원하지 않는 설정입니다.")

    CONFIG_DIR.mkdir(parents=True, exist_ok=True)
    # A tray click and a Firefox click can arrive in separate processes.
    with (CONFIG_DIR / "settings.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        current = read_settings()
        if current[key] != value:
            current[key] = value
            store.save(current)
        return current
