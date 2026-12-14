#!/usr/bin/env bash
set -euo pipefail
RULE_FILE="/etc/udev/rules.d/70-kreo-griffin-mouse.rules"
cat <<'EOF' | sudo tee "$RULE_FILE"
SUBSYSTEM=="usb", ATTR{idVendor}=="04d9", ATTR{idProduct}=="a09f", TAG+="uaccess"
SUBSYSTEM=="usb", ATTR{idVendor}=="1a2c", ATTR{idProduct}=="8ff0", TAG+="uaccess"
SUBSYSTEM=="usb", ATTR{idVendor}=="1a2c", ATTR{idProduct}=="a157", TAG+="uaccess"
EOF
sudo udevadm control --reload-rules
sudo udevadm trigger --subsystem-match=usb --attr-match=idVendor=04d9 --attr-match=idProduct=a09f
sudo udevadm trigger --subsystem-match=usb --attr-match=idVendor=1a2c
echo "Installed $RULE_FILE (Kreo Griffin mouse + EvoFox Ronin auto-reset). Unplug and replug if permissions don't update immediately."
