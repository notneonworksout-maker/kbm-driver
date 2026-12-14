/**
 * GameSir Cyclone 2 Controller UI (Live sticks/triggers/buttons, profiles 1-4, rumble, 4-zone RGB, power)
 */
(function () {
  let pollTimer = null;
  let lastConnected = false;

  function hexToRgb(hex) {
    const clean = (hex || '#000000').replace('#', '');
    return [
      parseInt(clean.slice(0, 2), 16) || 0,
      parseInt(clean.slice(2, 4), 16) || 0,
      parseInt(clean.slice(4, 6), 16) || 0,
    ];
  }

  function drawStick(canvasId, x, y) {
    const c = document.getElementById(canvasId);
    if (!c) return;
    const ctx = c.getContext('2d');
    const w = c.width, h = c.height, cx = w / 2, cy = h / 2, r = w / 2 - 10;
    ctx.clearRect(0, 0, w, h);

    // Crosshair + deadzone ring
    ctx.strokeStyle = 'rgba(255,255,255,0.12)';
    ctx.lineWidth = 1;
    ctx.beginPath();
    ctx.moveTo(cx, 8); ctx.lineTo(cx, h - 8);
    ctx.moveTo(8, cy); ctx.lineTo(w - 8, cy);
    ctx.stroke();

    ctx.beginPath();
    ctx.arc(cx, cy, r * 0.15, 0, Math.PI * 2);
    ctx.stroke();

    // Stick dot
    const nx = ((x - 128) / 128) * r;
    const ny = ((y - 128) / 128) * r;
    const accent = getComputedStyle(document.documentElement).getPropertyValue('--accent').trim() || '#d6ff36';
    ctx.fillStyle = accent;
    ctx.beginPath();
    ctx.arc(cx + nx, cy + ny, 8, 0, Math.PI * 2);
    ctx.fill();
  }

  async function pollController() {
    const tab = document.getElementById('tab-controller');
    const isVisible = tab && tab.classList.contains('active');
    if (!isVisible && lastConnected) return;

    try {
      const res = await fetch('/api/controller/status');
      const d = await res.json();
      if (!d.ok) return;
      lastConnected = !!d.connected;

      const badge = document.getElementById('ctrlStatusBadge');
      const text = document.getElementById('ctrlStatusText');
      if (d.connected) {
        const bolt = d.charging ? '⚡ ' : '';
        if (badge) badge.textContent = `${bolt}${d.battery}% · Profile ${d.profile}`;
        if (text) text.textContent = `Connected to GameSir Cyclone 2 (${d.devicePath}) · VID ${d.vid} PID ${d.pid}`;
      } else {
        if (badge) badge.textContent = 'Disconnected';
        if (text) text.textContent = 'Connect your GameSir Cyclone 2 (USB or 2.4G dongle in XInput mode) to configure.';
      }

      document.querySelectorAll('#ctrlProfileButtons [data-cprof]').forEach((btn) => {
        const active = d.connected && parseInt(btn.dataset.cprof, 10) === d.profile;
        btn.classList.toggle('btn-action-primary', active);
        btn.classList.toggle('btn-action-secondary', !active);
        btn.disabled = !d.connected;
      });

      const btnRumble = document.getElementById('btnCtrlRumble');
      const btnRgb = document.getElementById('btnCtrlApplyRgb');
      if (btnRumble) btnRumble.disabled = !d.connected;
      if (btnRgb) btnRgb.disabled = !d.connected;

      drawStick('ctrlStickL', d.lx ?? 128, d.ly ?? 128);
      drawStick('ctrlStickR', d.rx ?? 128, d.ry ?? 128);
      const lv = document.getElementById('ctrlStickLVal');
      const rv = document.getElementById('ctrlStickRVal');
      if (lv) lv.textContent = `L: ${d.lx ?? 128}, ${d.ly ?? 128}`;
      if (rv) rv.textContent = `R: ${d.rx ?? 128}, ${d.ry ?? 128}`;

      const lt = d.lt || 0, rt = d.rt || 0;
      const ltVal = document.getElementById('ctrlLtVal');
      const rtVal = document.getElementById('ctrlRtVal');
      const ltBar = document.getElementById('ctrlLtBar');
      const rtBar = document.getElementById('ctrlRtBar');
      if (ltVal) ltVal.textContent = String(lt);
      if (rtVal) rtVal.textContent = String(rt);
      if (ltBar) ltBar.style.width = `${Math.round((lt / 255) * 100)}%`;
      if (rtBar) rtBar.style.width = `${Math.round((rt / 255) * 100)}%`;

      const dpadEl = document.getElementById('ctrlDpadBadge');
      if (dpadEl) dpadEl.textContent = `D-Pad: ${d.dpad || 'neutral'}`;

      const btnsEl = document.getElementById('ctrlPressedBtns');
      if (btnsEl) {
        const list = d.buttons && d.buttons.length ? d.buttons.join(' + ') : '—';
        btnsEl.textContent = `Pressed: ${list}`;
      }
    } catch (_) {}
  }

  document.addEventListener('DOMContentLoaded', () => {
    const feedback = document.getElementById('ctrlActionFeedback');

    document.getElementById('ctrlProfileButtons')?.addEventListener('click', async (ev) => {
      const btn = ev.target.closest('[data-cprof]');
      if (!btn) return;
      const profile = parseInt(btn.dataset.cprof, 10);
      const res = await fetch('/api/controller/profile', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ profile }),
      }).then((r) => r.json()).catch(() => ({ ok: false }));
      if (feedback) feedback.textContent = res.ok ? `Switched to Profile ${profile}` : `Error: ${res.error || 'failed'}`;
      pollController();
    });

    document.getElementById('btnCtrlRumble')?.addEventListener('click', async () => {
      const res = await fetch('/api/controller/rumble', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ left: 192, right: 192 }),
      }).then((r) => r.json()).catch(() => ({ ok: false }));
      if (feedback) feedback.textContent = res.ok ? 'Rumble pulse sent!' : `Error: ${res.error || 'failed'}`;
    });

    const briSlider = document.getElementById('ctrlRgbBri');
    const briVal = document.getElementById('ctrlRgbBriVal');
    briSlider?.addEventListener('input', () => {
      if (briVal) briVal.textContent = `${briSlider.value}%`;
    });

    document.getElementById('btnCtrlApplyRgb')?.addEventListener('click', async () => {
      const colors = [
        ...hexToRgb(document.getElementById('ctrlRgbLeft')?.value),
        ...hexToRgb(document.getElementById('ctrlRgbRight')?.value),
        ...hexToRgb(document.getElementById('ctrlRgbProfile')?.value),
        ...hexToRgb(document.getElementById('ctrlRgbHome')?.value),
      ];
      const brightness = parseInt(briSlider?.value || '100', 10);
      const res = await fetch('/api/controller/rgb', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ colors, brightness }),
      }).then((r) => r.json()).catch(() => ({ ok: false }));
      if (feedback) feedback.textContent = res.ok ? 'Controller RGB updated!' : `Error: ${res.error || 'failed'}`;
    });

    document.getElementById('ctrlPickupWake')?.addEventListener('change', async (ev) => {
      await fetch('/api/controller/power', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ pickupWake: ev.target.checked }),
      }).catch(() => {});
    });

    document.getElementById('ctrlSleepTimeout')?.addEventListener('change', async (ev) => {
      await fetch('/api/controller/power', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ sleepMinutes: parseInt(ev.target.value, 10) || 0 }),
      }).catch(() => {});
    });

    drawStick('ctrlStickL', 128, 128);
    drawStick('ctrlStickR', 128, 128);
    pollController();
    pollTimer = setInterval(pollController, 120);
  });
})();
