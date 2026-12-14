#!/usr/bin/env python3
"""
KBM Driver — GNOME System Tray Companion (AppIndicator3)
Shows live EvoFox Ronin battery, inline Keyboard Profiles, and inline Kreo Griffin Mouse DPI presets.
"""
import argparse
import json
import os
import signal
import subprocess
import threading
import urllib.request

import gi

gi.require_version("Gtk", "3.0")
gi.require_version("AppIndicator3", "0.1")
from gi.repository import AppIndicator3, GLib, Gtk


APP_DIR = os.path.dirname(os.path.abspath(__file__))
ICON_PATH = os.path.join(APP_DIR, "web", "assets", "kbm-icon-192.png")
DPI_PRESETS = [400, 800, 1200, 1600, 2400, 3200]


class KbmTray:
    def __init__(self, port: int):
        self.base_url = f"http://127.0.0.1:{port}"
        self._polling = False
        self._menu_sig = None

        icon = ICON_PATH if os.path.isfile(ICON_PATH) else "input-keyboard"
        self.indicator = AppIndicator3.Indicator.new(
            "kbm-driver-tray",
            icon,
            AppIndicator3.IndicatorCategory.HARDWARE,
        )
        self.indicator.set_status(AppIndicator3.IndicatorStatus.ACTIVE)
        self.indicator.set_label("KBM …", "⚡ 100%")

        self._rebuild_menu(
            status_text="Checking KBM Driver…",
            ctrl_text=None,
            watcher_text="Auto-Switch: Off",
            profiles=[],
            active_profile=None,
            current_dpi=1200,
        )

        GLib.idle_add(lambda: self.poll_async(force=False) or False)
        GLib.timeout_add_seconds(30, lambda: self.poll_async(force=False) or True)

    def _rebuild_menu(self, status_text, ctrl_text, watcher_text, profiles, active_profile, current_dpi):
        sig = (status_text, ctrl_text, watcher_text, tuple(profiles), active_profile, current_dpi)
        if sig == self._menu_sig:
            return
        self._menu_sig = sig

        menu = Gtk.Menu()

        item_status = Gtk.MenuItem(label=status_text)
        item_status.set_sensitive(False)
        menu.append(item_status)

        if ctrl_text:
            item_ctrl = Gtk.MenuItem(label=ctrl_text)
            item_ctrl.set_sensitive(False)
            menu.append(item_ctrl)

        item_watcher = Gtk.MenuItem(label=watcher_text)
        item_watcher.set_sensitive(False)
        menu.append(item_watcher)

        menu.append(Gtk.SeparatorMenuItem())

        # Inline Mouse DPI selector
        dpi_hdr = Gtk.MenuItem(label=f"Mouse DPI ({current_dpi})")
        dpi_hdr.set_sensitive(False)
        menu.append(dpi_hdr)
        for dpi in DPI_PRESETS:
            prefix = "● " if dpi == current_dpi else "   "
            mi = Gtk.MenuItem(label=f"{prefix}{dpi} DPI")
            mi.connect("activate", self.on_set_dpi, dpi)
            menu.append(mi)

        menu.append(Gtk.SeparatorMenuItem())

        # Inline Keyboard Profiles
        if profiles:
            hdr = Gtk.MenuItem(label="Keyboard Profiles")
            hdr.set_sensitive(False)
            menu.append(hdr)
            for key, name in profiles:
                prefix = "● " if key == active_profile else "   "
                mi = Gtk.MenuItem(label=f"{prefix}{name}")
                mi.connect("activate", self.on_switch_profile, key)
                menu.append(mi)
            menu.append(Gtk.SeparatorMenuItem())

        item_open = Gtk.MenuItem(label="Open KBM Driver")
        item_open.connect("activate", self.on_open_ui)
        menu.append(item_open)

        item_refresh = Gtk.MenuItem(label="Refresh Now")
        item_refresh.connect("activate", lambda _: self.poll_async(force=True))
        menu.append(item_refresh)

        menu.append(Gtk.SeparatorMenuItem())

        item_quit = Gtk.MenuItem(label="Quit KBM Driver")
        item_quit.connect("activate", self.on_quit)
        menu.append(item_quit)

        menu.show_all()
        self.menu = menu
        self.indicator.set_menu(menu)

    def api_get(self, path: str):
        req = urllib.request.Request(self.base_url + path, method="GET")
        with urllib.request.urlopen(req, timeout=3) as resp:
            return json.loads(resp.read().decode("utf-8"))

    def api_post(self, path: str, payload: dict):
        data = json.dumps(payload).encode("utf-8")
        req = urllib.request.Request(
            self.base_url + path,
            data=data,
            headers={"Content-Type": "application/json"},
            method="POST",
        )
        with urllib.request.urlopen(req, timeout=3) as resp:
            return json.loads(resp.read().decode("utf-8"))

    def poll_async(self, force: bool = False):
        if self._polling:
            return
        self._polling = True
        threading.Thread(target=self._poll_worker, args=(force,), daemon=True).start()

    def _poll_worker(self, force: bool):
        try:
            q = "?refresh=1" if force else ""
            st = self.api_get("/api/status" + q)
            profiles = []
            active_profile = st.get("watcher", {}).get("activeProfile")
            current_dpi = 1200
            try:
                dpi_res = self.api_get("/api/mouse/dpi")
                current_dpi = int(dpi_res.get("dpi", 1200))
            except Exception:
                pass
            ctrl = None
            try:
                ctrl = self.api_get("/api/controller/status")
            except Exception:
                ctrl = None
            try:
                latest = self.api_get("/api/backups/latest.json")
                raw_profs = latest.get("profiles", {})
                if not active_profile:
                    active_profile = latest.get("currentProfile")
                for key, prof in raw_profs.items():
                    name = prof.get("name", key) if isinstance(prof, dict) else str(key)
                    profiles.append((key, name))
            except Exception:
                pass
            GLib.idle_add(self._apply_status, st, ctrl, profiles, active_profile, current_dpi)
        except Exception:
            GLib.idle_add(Gtk.main_quit)
        finally:
            self._polling = False

    def _apply_status(self, st: dict, ctrl, profiles, active_profile, current_dpi):
        dev = st.get("device", {})
        watcher = st.get("watcher", {})

        if dev.get("connected") and dev.get("isOnline"):
            batt = dev.get("battery", 0)
            mode = dev.get("mode", "2.4G")
            fw = dev.get("firmware", "--")
            if mode == "USB":
                self.indicator.set_label("USB", "⚡ 100%")
                status_text = f"Ronin 75% • USB Wired • FW {fw}"
            else:
                bolt = "⚡ " if dev.get("isCharging") else ""
                self.indicator.set_label(f"{bolt}{batt}%", "⚡ 100%")
                status_text = f"Ronin 75% • {bolt}{batt}% ({mode}) • FW {fw}"
        elif dev.get("connected"):
            self.indicator.set_label("Asleep", "⚡ 100%")
            status_text = f"Receiver Ready ({dev.get('mode', '2.4G')}) • Keyboard Asleep"
        else:
            self.indicator.set_label("Offline", "⚡ 100%")
            status_text = "Keyboard Disconnected"

        ctrl_text = None
        if isinstance(ctrl, dict) and ctrl.get("connected"):
            cbatt = ctrl.get("battery", 0)
            cbolt = "⚡ " if ctrl.get("charging") else ""
            cprof = ctrl.get("profile", 1)
            ctrl_text = f"Cyclone 2 • {cbolt}{cbatt}% • Profile {cprof}"

        if watcher.get("enabled"):
            mp = watcher.get("matchedProcess")
            ap = watcher.get("activeProfile")
            watcher_text = f"Auto-Switch: {mp} → {ap}" if mp else "Auto-Switch: Active"
        else:
            watcher_text = "Auto-Switch: Off"

        self._rebuild_menu(status_text, ctrl_text, watcher_text, profiles, active_profile, current_dpi)
        return False

    def on_set_dpi(self, _widget, dpi: int):
        def worker():
            try:
                self.api_post("/api/mouse/dpi", {"dpi": dpi})
            except Exception:
                pass
            GLib.idle_add(lambda: self.poll_async(force=False) or False)

        threading.Thread(target=worker, daemon=True).start()

    def on_switch_profile(self, _widget, profile_key: str):
        def worker():
            try:
                self.api_post("/api/switch-profile", {"profile": profile_key})
            except Exception:
                pass
            GLib.idle_add(lambda: self.poll_async(force=False) or False)

        threading.Thread(target=worker, daemon=True).start()

    def on_open_ui(self, _widget):
        subprocess.Popen(["xdg-open", self.base_url])

    def on_quit(self, _widget):
        def worker():
            try:
                self.api_post("/api/quit", {})
            except Exception:
                pass
            GLib.idle_add(Gtk.main_quit)

        threading.Thread(target=worker, daemon=True).start()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--port", type=int, default=3477)
    args = parser.parse_args()

    signal.signal(signal.SIGINT, signal.SIG_DFL)
    KbmTray(args.port)
    Gtk.main()


if __name__ == "__main__":
    main()
