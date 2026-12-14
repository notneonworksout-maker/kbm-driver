/**
 * Kreo Griffin Mouse (Holtek 04D9:A09F) UI Controller
 * Clean 6-button view + instant DPI presets & Raw FPS mode + collapsible advanced slots.
 */
(function () {
  const PRIMARY_SLOTS = [
    { idx: 0, label: 'Left Click' },
    { idx: 1, label: 'Right Click' },
    { idx: 2, label: 'Middle Click (Wheel)' },
    { idx: 3, label: 'Side Back' },
    { idx: 4, label: 'Side Forward' },
    { idx: 5, label: 'DPI Button' },
  ];

  const EXTRA_LABELS = {
    6: 'Button 7 · Light Mode',
    7: 'Button 8 · Polling Rate',
    8: 'Button 9 · Rapid Fire',
    9: 'Button 10 · Extra',
    10: 'Slot 11',
    11: 'Slot 12',
    12: 'Slot 13',
    13: 'Slot 14',
    14: 'Wheel Up',
    15: 'Wheel Down',
  };

  const FUNCS = [
    { id: '01 00 f0 00', label: 'Left Click' },
    { id: '01 00 f1 00', label: 'Right Click' },
    { id: '01 00 f2 00', label: 'Middle Click' },
    { id: '01 00 f4 00', label: 'Mouse Back' },
    { id: '01 00 f3 00', label: 'Mouse Forward' },
    { id: '07 00 03 00', label: 'DPI Cycle' },
    { id: '07 00 01 00', label: 'DPI +' },
    { id: '07 00 02 00', label: 'DPI -' },
    { id: '05 00 03 00', label: 'Polling Rate Cycle' },
    { id: '0b 00 00 00', label: 'RGB Light Mode' },
    { id: '0a f0 32 02', label: 'Double Click' },
    { id: '0a f0 32 03', label: 'Triple Click' },
    { id: '04 00 01 00', label: 'Scroll Up' },
    { id: '04 00 02 00', label: 'Scroll Down' },
    { id: '00 01 06 00', label: 'Copy (Ctrl+C)' },
    { id: '00 01 19 00', label: 'Paste (Ctrl+V)' },
    { id: '00 01 1d 00', label: 'Undo (Ctrl+Z)' },
    { id: '00 04 2b 00', label: 'Switch Window (Alt+Tab)' },
    { id: '03 00 cd 00', label: 'Media Play / Pause' },
    { id: '03 00 e9 00', label: 'Volume Up' },
    { id: '03 00 ea 00', label: 'Volume Down' },
    { id: '03 00 e2 00', label: 'Mute Audio' },
    { id: '00 00 00 00', label: 'Disabled' },
  ];

  let mouseState = { detected: false, hasPermission: false, layer1: [], layer2: [] };
  let activeLayer = 1;
  let workingTable = new Array(64).fill(0);
  let currentDpi = 1200;
  let currentRawFps = false;

  function bytesToHex4(arr, idx) {
    return [0, 1, 2, 3]
      .map((i) => (arr[idx * 4 + i] || 0).toString(16).padStart(2, '0'))
      .join(' ');
  }

  function hex4ToBytes(hex) {
    return hex.trim().split(/\s+/).map((h) => parseInt(h, 16) & 0xff);
  }

  const HID_KEY_MAP = {
    KeyA: 0x04, KeyB: 0x05, KeyC: 0x06, KeyD: 0x07, KeyE: 0x08, KeyF: 0x09, KeyG: 0x0a,
    KeyH: 0x0b, KeyI: 0x0c, KeyJ: 0x0d, KeyK: 0x0e, KeyL: 0x0f, KeyM: 0x10, KeyN: 0x11,
    KeyO: 0x12, KeyP: 0x13, KeyQ: 0x14, KeyR: 0x15, KeyS: 0x16, KeyT: 0x17, KeyU: 0x18,
    KeyV: 0x19, KeyW: 0x1a, KeyX: 0x1b, KeyY: 0x1c, KeyZ: 0x1d,
    Digit1: 0x1e, Digit2: 0x1f, Digit3: 0x20, Digit4: 0x21, Digit5: 0x22,
    Digit6: 0x23, Digit7: 0x24, Digit8: 0x25, Digit9: 0x26, Digit0: 0x27,
    Enter: 0x28, Escape: 0x29, Backspace: 0x2a, Tab: 0x2b, Space: 0x2c,
    F1: 0x3a, F2: 0x3b, F3: 0x3c, F4: 0x3d, F5: 0x3e, F6: 0x3f,
    F7: 0x40, F8: 0x41, F9: 0x42, F10: 0x43, F11: 0x44, F12: 0x45,
    Home: 0x4a, PageUp: 0x4b, Delete: 0x4c, End: 0x4d, PageDown: 0x4e,
    ArrowRight: 0x4f, ArrowLeft: 0x50, ArrowDown: 0x51, ArrowUp: 0x52,
  };

  function formatShortcutBytes(arr, idx) {
    const b0 = arr[idx * 4], b1 = arr[idx * 4 + 1], b2 = arr[idx * 4 + 2];
    if (b0 === 0x00 && b2 !== 0x00) {
      const mods = [];
      if (b1 & 1) mods.push('Ctrl');
      if (b1 & 2) mods.push('Shift');
      if (b1 & 4) mods.push('Alt');
      if (b1 & 8) mods.push('Win');
      const keyEntry = Object.entries(HID_KEY_MAP).find(([, v]) => v === b2);
      const keyName = keyEntry ? keyEntry[0].replace(/^Key|^Digit/, '') : `0x${b2.toString(16)}`;
      return `Key: ${[...mods, keyName].join('+')}`;
    }
    return null;
  }

  function buildButtonRow(slotIdx, title) {
    const curHex = bytesToHex4(workingTable, slotIdx);
    const row = document.createElement('div');
    row.className = 'extra-row';

    const info = document.createElement('div');
    info.className = 'extra-row-info';
    info.innerHTML = `<strong>${title}</strong>`;

    const controls = document.createElement('div');
    controls.style.display = 'flex';
    controls.style.gap = '6px';
    controls.style.alignItems = 'center';

    const sel = document.createElement('select');
    sel.style.height = '32px';
    sel.style.maxWidth = '195px';

    let matched = false;
    for (const f of FUNCS) {
      const opt = document.createElement('option');
      opt.value = f.id;
      opt.textContent = f.label;
      if (f.id === curHex) {
        opt.selected = true;
        matched = true;
      }
      sel.appendChild(opt);
    }
    if (!matched) {
      const shortcutText = formatShortcutBytes(workingTable, slotIdx);
      const opt = document.createElement('option');
      opt.value = curHex;
      opt.textContent = shortcutText || `Factory (${curHex.toUpperCase()})`;
      opt.selected = true;
      sel.appendChild(opt);
    }

    sel.addEventListener('change', () => {
      const b = hex4ToBytes(sel.value);
      for (let j = 0; j < 4; j++) workingTable[slotIdx * 4 + j] = b[j] || 0;
    });

    // 1-click keyboard shortcut recorder (e.g. Ctrl+Shift+M, Space, F12)
    const recBtn = document.createElement('button');
    recBtn.type = 'button';
    recBtn.className = 'btn-action-secondary extra-row-btn';
    recBtn.textContent = 'Record';
    recBtn.title = 'Press any key or Ctrl/Shift/Alt/Win combo to bind to this button';
    recBtn.addEventListener('click', () => {
      recBtn.textContent = 'Press key…';
      recBtn.classList.add('btn-action-primary');
      const onKey = (ev) => {
        if (['Control', 'Shift', 'Alt', 'Meta'].includes(ev.key)) return;
        ev.preventDefault();
        ev.stopPropagation();
        window.removeEventListener('keydown', onKey, true);
        recBtn.textContent = 'Record';
        recBtn.classList.remove('btn-action-primary');
        const hid = HID_KEY_MAP[ev.code];
        if (!hid) return;
        let mod = 0;
        if (ev.ctrlKey) mod |= 1;
        if (ev.shiftKey) mod |= 2;
        if (ev.altKey) mod |= 4;
        if (ev.metaKey) mod |= 8;
        workingTable[slotIdx * 4 + 0] = 0x00;
        workingTable[slotIdx * 4 + 1] = mod;
        workingTable[slotIdx * 4 + 2] = hid;
        workingTable[slotIdx * 4 + 3] = 0x00;
        renderTable();
      };
      window.addEventListener('keydown', onKey, true);
    });

    controls.appendChild(sel);
    controls.appendChild(recBtn);
    row.appendChild(info);
    row.appendChild(controls);
    return row;
  }

  function renderTable() {
    const primary = document.getElementById('mouseButtonsList');
    const adv = document.getElementById('mouseButtonsAdvanced');
    if (!primary) return;
    primary.innerHTML = '';
    for (const s of PRIMARY_SLOTS) {
      primary.appendChild(buildButtonRow(s.idx, s.label));
    }
    if (adv) {
      adv.innerHTML = '';
      for (let i = 6; i < 16; i++) {
        adv.appendChild(buildButtonRow(i, EXTRA_LABELS[i] || `Slot ${i + 1}`));
      }
    }
  }

  function renderDpiUI() {
    const badge = document.getElementById('mouseDpiBadge');
    const headerVal = document.getElementById('headerMouseDpiVal');
    const rawCb = document.getElementById('mouseRawFps');
    if (badge) badge.textContent = `${currentDpi} DPI${currentRawFps ? ' · Raw' : ''}`;
    if (headerVal) headerVal.textContent = `${currentDpi}`;
    if (rawCb) rawCb.checked = currentRawFps;

    document.querySelectorAll('#mouseDpiPresets [data-dpi]').forEach((btn) => {
      const isOn = parseInt(btn.dataset.dpi, 10) === currentDpi;
      btn.classList.toggle('btn-action-primary', isOn);
      btn.classList.toggle('btn-action-secondary', !isOn);
    });
  }

  async function refreshDpi() {
    try {
      const res = await fetch('/api/mouse/dpi');
      const data = await res.json();
      if (data.ok) {
        currentDpi = data.dpi || 1200;
        currentRawFps = !!data.rawFps;
        renderDpiUI();
      }
    } catch (_) {}
  }

  async function applyDpi(dpi, rawFps) {
    try {
      const res = await fetch('/api/mouse/dpi', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ dpi, rawFps }),
      });
      const data = await res.json();
      if (data.ok) {
        currentDpi = data.dpi;
        currentRawFps = !!data.rawFps;
        renderDpiUI();
      }
    } catch (_) {}
  }

  async function refreshMouseStatus() {
    const badge = document.getElementById('mouseUsbBadge');
    const text = document.getElementById('mouseStatusText');
    const hint = document.getElementById('mouseUdevHint');
    const btnSave = document.getElementById('btnMouseSave');
    const btnReset = document.getElementById('btnMouseReset');
    const btnProbe = document.getElementById('btnMouseProbe');

    try {
      const res = await fetch('/api/mouse/status');
      const data = await res.json();
      mouseState = data;
      workingTable = [...(activeLayer === 2 ? data.layer2 : data.layer1)];
      renderTable();

      if (!data.detected) {
        if (badge) badge.textContent = 'Disconnected';
        if (text) text.textContent = 'Kreo Griffin (04D9:A09F) not detected. Plug it in and click Refresh USB.';
        if (hint) hint.hidden = true;
      } else if (!data.hasPermission) {
        if (badge) badge.textContent = `${data.usbPath} · Needs udev`;
        if (text) text.textContent = `Detected "${data.productName}" (${data.vid}:${data.pid}). DPI presets work now; run udev once for button flashing.`;
        if (hint) hint.hidden = false;
      } else {
        if (badge) badge.textContent = `${data.usbPath} · Ready`;
        if (text) text.textContent = `Connected to "${data.productName}" (${data.vid}:${data.pid}).`;
        if (hint) hint.hidden = true;
      }

      const canWrite = !!(data.detected && data.hasPermission);
      if (btnSave) btnSave.disabled = !canWrite;
      if (btnReset) btnReset.disabled = !canWrite;
      if (btnProbe) btnProbe.disabled = !canWrite;
    } catch (_) {}
  }

  document.addEventListener('DOMContentLoaded', () => {
    document.getElementById('headerMouseDpiPill')?.addEventListener('click', () => {
      document.querySelector('.nav-item[data-tab="tab-mouse"]')?.click();
    });

    document.getElementById('mouseDpiPresets')?.addEventListener('click', (ev) => {
      const btn = ev.target.closest('[data-dpi]');
      if (!btn) return;
      applyDpi(parseInt(btn.dataset.dpi, 10), currentRawFps);
    });

    document.getElementById('mouseRawFps')?.addEventListener('change', (ev) => {
      applyDpi(currentDpi, ev.target.checked);
    });

    document.getElementById('btnMouseRefresh')?.addEventListener('click', refreshMouseStatus);

    document.getElementById('mouseLayerSelect')?.addEventListener('change', (ev) => {
      activeLayer = parseInt(ev.target.value, 10) || 1;
      workingTable = [...(activeLayer === 2 ? mouseState.layer2 : mouseState.layer1)];
      renderTable();
    });

    document.getElementById('btnMouseProbe')?.addEventListener('click', async () => {
      const out = document.getElementById('mouseProbeResult');
      if (out) out.textContent = 'Probing…';
      try {
        const res = await fetch('/api/mouse/probe', { method: 'POST' });
        const data = await res.json();
        if (out) {
          out.textContent = data.ok
            ? `OK · checksum=${data.checksumOk ? 'VALID' : 'MISMATCH'}`
            : `Error: ${data.error}`;
        }
      } catch (e) {
        if (out) out.textContent = `Error: ${e.message}`;
      }
    });

    document.getElementById('btnMouseSave')?.addEventListener('click', async () => {
      const out = document.getElementById('mouseProbeResult');
      try {
        const res = await fetch('/api/mouse/buttons', {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ layer: activeLayer, table: workingTable }),
        });
        const data = await res.json();
        if (out) {
          out.textContent = data.ok
            ? `Layer ${activeLayer} saved to mouse!`
            : `Save failed: ${data.error}`;
        }
        if (data.ok) await refreshMouseStatus();
      } catch (e) {
        if (out) out.textContent = `Save error: ${e.message}`;
      }
    });

    document.getElementById('btnMouseReset')?.addEventListener('click', async () => {
      const out = document.getElementById('mouseProbeResult');
      try {
        const res = await fetch('/api/mouse/reset', {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ layer: activeLayer }),
        });
        const data = await res.json();
        if (out) {
          out.textContent = data.ok
            ? `Layer ${activeLayer} reset to defaults!`
            : `Reset failed: ${data.error}`;
        }
        if (data.ok) await refreshMouseStatus();
      } catch (e) {
        if (out) out.textContent = `Reset error: ${e.message}`;
      }
    });

    setTimeout(() => {
      refreshDpi();
      refreshMouseStatus();
    }, 500);
  });
})();
