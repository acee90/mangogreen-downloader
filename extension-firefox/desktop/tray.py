"""Show and control the user's MeTube service in a StatusNotifier system tray."""

import os
from pathlib import Path
import socket
import sys

import gi

gi.require_version("Dbusmenu", "0.4")
from gi.repository import Dbusmenu, Gio, GLib

from engine import CONTROL_SOCKET
from preferences import ROOT, SETTINGS_PATH, read_settings, set_setting


SYSTEMD = "org.freedesktop.systemd1"
ENGINE = "metube-engine.service"
WATCHER = "org.kde.StatusNotifierWatcher"
ITEM = "org.kde.StatusNotifierItem"
ITEM_PATH = "/StatusNotifierItem"
MENU_PATH = "/Menu"


def menu_item(parent, label, action=None):
    item = Dbusmenu.Menuitem.new()
    item.property_set("label", label)
    if action:
        item.connect("item-activated", lambda *_: action())
    parent.child_append(item)
    return item


class Tray:
    def __init__(self):
        self.bus = Gio.bus_get_sync(Gio.BusType.SESSION)
        self.manager = self.proxy("/org/freedesktop/systemd1", "Manager")
        self.manager.Subscribe()
        path = self.manager.LoadUnit("(s)", ENGINE)
        self.manager.RefUnit("(s)", ENGINE)
        self.unit = self.proxy(path, "Unit")
        self.service = self.proxy(path, "Service")

        self.menu = Dbusmenu.Server.new(MENU_PATH)
        root = Dbusmenu.Menuitem.new()
        self.status = menu_item(root, "엔진 상태 확인 중")
        self.status.property_set_bool("enabled", False)
        self.restart = menu_item(root, "작업 후 다시 시작", lambda: self.after_downloads("restart"))
        self.stop = menu_item(root, "작업 후 중지", lambda: self.after_downloads("stop"))
        preferences = menu_item(root, "설정")
        preferences.property_set("children-display", "submenu")
        limits = menu_item(preferences, "최대 동시 다운로드 (다음 시작부터)")
        limits.property_set("children-display", "submenu")
        self.choices = {}
        selected = read_settings()["max_concurrent_downloads"]
        for limit in sorted({1, 2, 3, 4, 5, selected}):
            choice = menu_item(limits, f"{limit}개", lambda limit=limit: self.save("max_concurrent_downloads", limit))
            choice.property_set("toggle-type", "radio")
            self.choices[limit] = choice
        self.auto_shutdown = menu_item(preferences, "다운로드 완료 후 자동 종료", self.toggle_shutdown)
        self.auto_shutdown.property_set("toggle-type", "checkmark")
        menu_item(root, "종료 (Quit)", self.quit)
        self.sync_settings()
        self.settings_monitor = Gio.File.new_for_path(str(SETTINGS_PATH)).monitor_file(Gio.FileMonitorFlags.NONE, None)
        self.settings_monitor.connect("changed", self.sync_settings)
        self.menu.set_root(root)

        # The shell renders the menu exported by libdbusmenu.
        self.properties = {
            "Id": GLib.Variant("s", "metube-local"),
            "Category": GLib.Variant("s", "ApplicationStatus"),
            "Title": GLib.Variant("s", "MeTube"),
            "Status": GLib.Variant("s", "Active"),
            "IconName": GLib.Variant("s", str(ROOT / "extension-firefox/icon.svg")),
            "ItemIsMenu": GLib.Variant("b", True),
            "Menu": GLib.Variant("o", MENU_PATH),
        }
        props = "".join(f'<property name="{key}" type="{val.get_type_string()}" access="read"/>'
                        for key, val in self.properties.items())
        interface = Gio.DBusNodeInfo.new_for_xml(
            f'<node><interface name="{ITEM}">{props}<signal name="NewTitle"/></interface></node>'
        ).interfaces[0]
        register_object = getattr(self.bus, "register_object_with_closures2", self.bus.register_object)
        register_object(ITEM_PATH, interface, None, self.get_property, None)
        self.unit.connect("g-properties-changed", self.refresh)
        self.service.connect("g-properties-changed", self.refresh)
        self.refresh()
        Gio.bus_watch_name_on_connection(self.bus, WATCHER, Gio.BusNameWatcherFlags.NONE,
                                         self.register, None)

    def proxy(self, path, interface):
        return Gio.DBusProxy.new_sync(self.bus, Gio.DBusProxyFlags.GET_INVALIDATED_PROPERTIES,
                                      None, SYSTEMD, path, f"{SYSTEMD}.{interface}", None)

    def get_property(self, _bus, _sender, _path, _interface, name):
        return self.properties[name]

    def register(self, bus, _name, owner):
        # Watch the name so a shell restart also restores the icon. Registration
        # must be async: the host can query this object before replying.
        bus.call(owner, "/StatusNotifierWatcher", WATCHER, "RegisterStatusNotifierItem",
                 GLib.Variant("(s)", (ITEM_PATH,)), None, Gio.DBusCallFlags.NONE, -1, None,
                 self.registered)

    @staticmethod
    def registered(bus, result):
        try:
            bus.call_finish(result)
        except GLib.Error as exc:
            print(f"MeTube tray registration: {exc.message}", file=sys.stderr)

    def refresh(self, *_):
        state = self.unit.get_cached_property("ActiveState").get_string()
        status = self.service.get_cached_property("StatusText").get_string()
        labels = {"active": "실행 중", "activating": "시작 중", "deactivating": "중지 중",
                  "inactive": "종료됨", "failed": "시작 실패"}
        if state not in ("active", "activating") or not status:
            status = labels.get(state, state)
        title = f"MeTube · {status}"
        self.status.property_set("label", title)
        self.restart.property_set_bool("enabled", state == "active")
        self.stop.property_set_bool("enabled", state == "active")
        if self.properties["Title"].get_string() != title:
            self.properties["Title"] = GLib.Variant("s", title)
            self.bus.emit_signal(None, ITEM_PATH, ITEM, "NewTitle", None)

    def quit(self):
        # Stop the engine now. systemd also stops this tray through BindsTo.
        try:
            self.manager.call_sync("StopUnit", GLib.Variant("(ss)", (ENGINE, "replace")),
                                   Gio.DBusCallFlags.NONE, 3000, None)
        except GLib.Error as exc:
            self.status.property_set("label", f"엔진 제어 실패 · {exc.message}")

    def after_downloads(self, action):
        path = Path(os.environ["XDG_RUNTIME_DIR"]) / "metube-engine" / CONTROL_SOCKET
        try:
            with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as control:
                control.sendto(action.encode(), str(path))
        except OSError as exc:
            self.status.property_set("label", f"엔진 제어 실패 · {exc.strerror}")

    def toggle_shutdown(self):
        self.save("auto_shutdown", not read_settings()["auto_shutdown"])

    def save(self, key, value):
        try:
            set_setting(key, value)
        except (OSError, ValueError) as exc:
            self.status.property_set("label", f"설정 저장 실패 · {exc}")
            return
        self.sync_settings()

    def sync_settings(self, *_):
        selected = read_settings()
        for value, item in self.choices.items():
            item.property_set_int("toggle-state", int(value == selected["max_concurrent_downloads"]))
        self.auto_shutdown.property_set_int("toggle-state", int(selected["auto_shutdown"]))


if __name__ == "__main__":
    tray = Tray()
    GLib.MainLoop().run()
