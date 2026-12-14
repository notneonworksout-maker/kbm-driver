#!/usr/bin/env bash
set -euo pipefail
RULE_FILE="/etc/udev/rules.d/70-kreo-griffin-mouse.rules"
echo 'SUBSYSTEM=="usb", ATTR{idVendor}=="04d9", ATTR{idProduct}=="a09f", TAG+="uaccess"' | sudo tee "$RULE_FILE"
sudo udevadm control --reload-rules
sudo udevadm trigger --subsystem-match=usb --attr-match=idVendor=04d9 --attr-match=idProduct=a09f
echo "Installed $RULE_FILE. Unplug and replug your Kreo Griffin mouse if permission doesn't update immediately."
