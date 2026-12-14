# KBM Driver

**Zero-dependency Linux Keyboard & Mouse Launch Center built in pure Rust.**

Works natively in **Zen, Firefox, Chrome, Brave, or any browser** (no WebHID required) via a lightweight local Rust HID/USB bridge that runs either **on-demand** (auto-exits 5s after you close the tab) or as a **GNOME System Tray** companion.

---

## Features

- **Unified Keyboard & Mouse Hub:** Manage both peripherals from one dark-themed app with 5 switchable themes (Obsidian, Cyber Cyan, Crimson, Amethyst, Light Lime).
- **Zero External Rust Crates:** Pure `std` Rust HTTP/WebSocket server, Linux `/dev/hidraw` driver, and `usbdevfs` control/bulk driver—compiles offline in ~5 seconds.
- **EvoFox Ronin 75% Wireless Keyboard (`1A2C:A157` / `1A2C:8FF0`):**
  - All 21 lighting effects + per-key Custom RGB + one-click **Quick Zone Painters** (WASD, FPS, MOBA, Arrows, F-Row, Numbers, Modifiers)
  - Dual-layer key remapping, sleep timer, response rate, Fn layer mode, battery & firmware telemetry
- **Kreo Griffin Mouse (`04D9:A09F` Holtek):**
  - Instant DPI presets (`400`–`3200`) + **Raw FPS Mode** (flat acceleration) in both the UI and GNOME tray
  - 6-button (16-slot) dual-layer onboard flash remapping with a 1-click **Keyboard Shortcut Recorder** and left-click safety guard
- **Pro Smart Features:**
  - **Smart Battery Saver & Low-Battery Alerts** (auto-dim below 25% on 2.4GHz, notifications at 20%/10%, auto-restore on USB-C)
  - **GNOME Screen-Lock Sync** (auto-off RGB on lock, restore on unlock)
  - **Live Audio Visualizer** (8-band PipeWire/PulseAudio equalizer with adjustable gain & 4 color palettes)
  - **Ambient Screen Sync** (vivid 16×6 Wayland screen color mirror with brightness slider)
  - **Game & App Auto-Switch** (`/proc` watcher switches keyboard profiles automatically when mapped games/apps launch)
  - **Automated Disk Backups** (rolling JSON snapshots in `backups/`) & **Dedicated Log File** (`evofox-ronin.log` with 2 MiB rotation)

---

## Quick Start

```bash
cargo build --release

# On-demand mode (opens in default browser, auto-exits when tab closes)
./target/release/evofox-ronin-app

# GNOME System Tray mode (live battery, quick DPI & profile switcher, background auto-switch)
./target/release/evofox-ronin-app --tray
```

### Linux USB / HID Permissions (udev)
```bash
# Kreo Griffin Mouse (04D9:A09F)
bash ./install-mouse-udev.sh

# EvoFox Ronin Keyboard (1A2C)
echo 'KERNEL=="hidraw*", ATTRS{idVendor}=="1a2c", MODE="0666"' | sudo tee /etc/udev/rules.d/99-evofox-ronin.rules
sudo udevadm control --reload-rules && sudo udevadm trigger
```

---

## Adding Your Own Keyboard or Mouse

KBM Driver uses a modular device registry in [`devices/`](devices/). Every `.json` descriptor placed in `devices/` is automatically discovered by `GET /api/devices`:

```json
{
  "id": "my-custom-keyboard",
  "type": "keyboard",
  "name": "My Keyboard",
  "vendor": "Vendor Name",
  "driver": "shinetek-hidraw-64",
  "usb": {
    "vendorId": "0x1A2C",
    "productIds": ["0xA157"],
    "usagePage": "0xFF02",
    "usage": "0x0002"
  },
  "capabilities": {
    "rgbEffects": 21,
    "perKeyRgb": true,
    "keyRemapLayers": 2
  }
}
```

To add support for a new controller protocol:
1. Drop a JSON descriptor into `devices/<device-id>.json`.
2. Add a Rust transport module under `src/` (using `/dev/hidraw*` or Linux `usbdevfs`).
3. Expose its REST/WebSocket routes in `src/main.rs` and add a matching tab module under `web/src/`.
