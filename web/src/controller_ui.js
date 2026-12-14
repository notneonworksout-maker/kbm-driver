/**
 * GameSir Cyclone 2 Controller UI — Full Centerpiece Visualizer + Detailed RGB Studio
 */
(function () {
  let activePattern = null;
  let lastConnected = false;

  function hexToRgb(hex) {
    const clean = (hex || '#000000').replace('#', '');
    return [
      parseInt(clean.slice(0, 2), 16) || 0,
      parseInt(clean.slice(2, 4), 16) || 0,
      parseInt(clean.slice(4, 6), 16) || 0,
    ];
  }

  function updateOverlayLeds(left, right, profile, home, briPct) {
    const op = Math.max(0.08, Math.min(1, briPct / 100));
    const elL = document.getElementById('ctrlLedLeft');
    const elR = document.getElementById('ctrlLedRight');
    const elP = document.getElementById('ctrlLedProfile');
    const elH = document.getElementById('ctrlLedHome');
    if (elL) { elL.setAttribute('stroke', left); elL.setAttribute('opacity', op); }
    if (elR) { elR.setAttribute('stroke', right); elR.setAttribute('opacity', op); }
    if (elP) { elP.setAttribute('fill', profile); elP.setAttribute('opacity', op); }
    if (elH) { elH.setAttribute('stroke', home); elH.setAttribute('opacity', op); }
  }

  function syncPreviewFromPickers() {
    const bri = parseInt(document.getElementById('ctrlRgbBri')?.value || '100', 10);
    updateOverlayLeds(
      document.getElementById('ctrlRgbLeft')?.value || '#00e5ff',
      document.getElementById('ctrlRgbRight')?.value || '#00e5ff',
      document.getElementById('ctrlRgbProfile')?.value || '#d6ff36',
      document.getElementById('ctrlRgbHome')?.value || '#ff1e8e',
      bri
    );
  }

  // Subtle live preview animation on the centerpiece SVG when an animated pattern is active
  let animTick = 0;
  setInterval(() => {
    const tab = document.getElementById('tab-controller');
    if (!activePattern || !tab || !tab.classList.contains('active')) return;
    animTick += 1;
    const bri = parseInt(document.getElementById('ctrlRgbBri')?.value || '100', 10);
    const hsl = (h) => `hsl(${Math.round(h % 360)}, 95%, 55%)`;
    if (activePattern === 'rainbow' || activePattern === 'flow') {
      const h = animTick * 8;
      updateOverlayLeds(hsl(h), hsl(h + 90), hsl(h + 180), hsl(h + 270), bri);
    } else if (activePattern === 'pulse') {
      const c = animTick % 12 < 6 ? '#8b5cf6' : '#00b4ff';
      updateOverlayLeds(c, c, c, c, bri);
    } else if (activePattern === 'standoff') {
      updateOverlayLeds('#0040ff', '#ff0500', '#ffffff', '#ff0500', bri);
    } else if (activePattern === 'alarm') {
      const c = animTick % 6 < 3 ? '#ff0000' : '#260000';
      updateOverlayLeds(c, c, c, c, bri);
    } else if (activePattern === 'cyberpunk') {
      const a = animTick % 10 < 5 ? '#00e5ff' : '#ff1e8e';
      const b = animTick % 10 < 5 ? '#ff1e8e' : '#00e5ff';
      updateOverlayLeds(a, b, '#d6ff36', b, bri);
    } else if (activePattern === 'blackwall') {
      const a = animTick % 8 < 4 ? '#ff0000' : '#550000';
      const b = animTick % 8 < 4 ? '#550000' : '#ff0000';
      updateOverlayLeds(a, b, '#ff0000', a, bri);
    } else if (activePattern === 'off') {
      updateOverlayLeds('#111', '#111', '#111', '#111', 5);
    }
  }, 140);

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
        if (text) text.textContent = `${d.devicePath} · VID ${d.vid} PID ${d.pid}`;
      } else {
        if (badge) badge.textContent = 'Disconnected';
        if (text) text.textContent = 'Connect GameSir Cyclone 2 (XInput mode)';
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

      // Update live stick dots on the full controller overlay
      const lx = d.lx ?? 128, ly = d.ly ?? 128, rx = d.rx ?? 128, ry = d.ry ?? 128;
      const dotL = document.getElementById('ctrlStickDotL');
      const dotR = document.getElementById('ctrlStickDotR');
      if (dotL) {
        dotL.setAttribute('cx', (194 + ((lx - 128) / 128) * 18).toFixed(1));
        dotL.setAttribute('cy', (158 + ((ly - 128) / 128) * 18).toFixed(1));
      }
      if (dotR) {
        dotR.setAttribute('cx', (356 + ((rx - 128) / 128) * 18).toFixed(1));
        dotR.setAttribute('cy', (236 + ((ry - 128) / 128) * 18).toFixed(1));
      }

      const lv = document.getElementById('ctrlStickLVal');
      const rv = document.getElementById('ctrlStickRVal');
      if (lv) lv.textContent = `L: ${lx}, ${ly}`;
      if (rv) rv.textContent = `R: ${rx}, ${ry}`;

      // Triggers
      const lt = d.lt || 0, rt = d.rt || 0;
      const ltVal = document.getElementById('ctrlLtVal');
      const rtVal = document.getElementById('ctrlRtVal');
      const ltBar = document.getElementById('ctrlLtBar');
      const rtBar = document.getElementById('ctrlRtBar');
      if (ltVal) ltVal.textContent = String(lt);
      if (rtVal) rtVal.textContent = String(rt);
      if (ltBar) ltBar.style.width = `${Math.round((lt / 255) * 100)}%`;
      if (rtBar) rtBar.style.width = `${Math.round((rt / 255) * 100)}%`;

      // Highlight pressed buttons on controller & shoulder pills
      const pressed = new Set(d.buttons || []);
      const toggle = (id, on) => document.getElementById(id)?.classList.toggle('is-pressed', on);
      toggle('ctrlBtnA', pressed.has('A'));
      toggle('ctrlBtnB', pressed.has('B'));
      toggle('ctrlBtnX', pressed.has('X'));
      toggle('ctrlBtnY', pressed.has('Y'));
      toggle('ctrlBtnView', pressed.has('View'));
      toggle('ctrlBtnMenu', pressed.has('Menu'));
      toggle('ctrlBtnShare', pressed.has('Share'));
      toggle('ctrlPillLB', pressed.has('LB'));
      toggle('ctrlPillRB', pressed.has('RB'));
      toggle('ctrlPillL4', pressed.has('L4'));
      toggle('ctrlPillR4', pressed.has('R4'));
      toggle('ctrlPillM', pressed.has('M'));
      toggle('ctrlDpadDot', d.dpad && d.dpad !== 'neutral');

      const dpadEl = document.getElementById('ctrlDpadBadge');
      if (dpadEl) dpadEl.textContent = `D-Pad: ${d.dpad || 'neutral'}`;
      const btnsEl = document.getElementById('ctrlPressedBtns');
      if (btnsEl) btnsEl.textContent = `Pressed: ${pressed.size ? [...pressed].join(' + ') : '—'}`;
    } catch (_) {}
  }

  document.addEventListener('DOMContentLoaded', () => {
    const feedback = document.getElementById('ctrlActionFeedback');
    const briSlider = document.getElementById('ctrlRgbBri');
    const briVal = document.getElementById('ctrlRgbBriVal');
    const spdSlider = document.getElementById('ctrlRgbSpd');
    const spdVal = document.getElementById('ctrlRgbSpdVal');
    const modeLbl = document.getElementById('ctrlRgbModeLabel');

    document.getElementById('ctrlProfileButtons')?.addEventListener('click', async (ev) => {
      const btn = ev.target.closest('[data-cprof]');
      if (!btn) return;
      const profile = parseInt(btn.dataset.cprof, 10);
      const res = await fetch('/api/controller/profile', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ profile }),
      }).then((r) => r.json()).catch(() => ({ ok: false }));
      if (feedback) feedback.textContent = res.ok ? `Profile ${profile} active` : `Error: ${res.error || 'failed'}`;
      pollController();
    });

    async function sendPattern(pat) {
      activePattern = pat;
      document.querySelectorAll('#ctrlRgbPatterns [data-cpat]').forEach((b) => {
        const on = b.dataset.cpat === pat;
        b.classList.toggle('btn-action-primary', on);
        b.classList.toggle('btn-action-secondary', !on);
      });
      if (modeLbl) modeLbl.textContent = `Effect: ${pat}`;
      const brightness = parseInt(briSlider?.value || '100', 10);
      const speed = parseInt(spdSlider?.value || '10', 10);
      const res = await fetch('/api/controller/rgb-pattern', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ pattern: pat, brightness, speed }),
      }).then((r) => r.json()).catch(() => ({ ok: false }));
      if (feedback) feedback.textContent = res.ok ? `Applied ${pat}` : `Error: ${res.error || 'failed'}`;
    }

    document.getElementById('ctrlRgbPatterns')?.addEventListener('click', (ev) => {
      const btn = ev.target.closest('[data-cpat]');
      if (!btn) return;
      sendPattern(btn.dataset.cpat);
    });

    briSlider?.addEventListener('input', () => {
      if (briVal) briVal.textContent = `${briSlider.value}%`;
      if (!activePattern) syncPreviewFromPickers();
    });
    briSlider?.addEventListener('change', () => {
      if (activePattern) sendPattern(activePattern);
    });

    spdSlider?.addEventListener('input', () => {
      if (spdVal) spdVal.textContent = String(spdSlider.value);
    });
    spdSlider?.addEventListener('change', () => {
      if (activePattern) sendPattern(activePattern);
    });

    // Per-light color pickers (+ Sync All option)
    const pickerIds = ['ctrlRgbLeft', 'ctrlRgbRight', 'ctrlRgbProfile', 'ctrlRgbHome'];
    for (const id of pickerIds) {
      document.getElementById(id)?.addEventListener('input', (ev) => {
        activePattern = null;
        if (document.getElementById('ctrlRgbSyncAll')?.checked) {
          for (const oid of pickerIds) {
            const el = document.getElementById(oid);
            if (el) el.value = ev.target.value;
          }
        }
        syncPreviewFromPickers();
      });
    }

    document.getElementById('btnCtrlApplyRgb')?.addEventListener('click', async () => {
      activePattern = null;
      document.querySelectorAll('#ctrlRgbPatterns [data-cpat]').forEach((b) => {
        b.classList.remove('btn-action-primary');
        b.classList.add('btn-action-secondary');
      });
      if (modeLbl) modeLbl.textContent = 'Static 4-Zone';
      syncPreviewFromPickers();
      const colors = pickerIds.flatMap((id) => hexToRgb(document.getElementById(id)?.value));
      const brightness = parseInt(briSlider?.value || '100', 10);
      const res = await fetch('/api/controller/rgb', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ colors, brightness }),
      }).then((r) => r.json()).catch(() => ({ ok: false }));
      if (feedback) feedback.textContent = res.ok ? 'Static 4-zone RGB saved!' : `Error: ${res.error || 'failed'}`;
    });

    // Rumble with strength slider
    const rumSlider = document.getElementById('ctrlRumbleStrength');
    const rumLbl = document.getElementById('ctrlRumbleVal');
    rumSlider?.addEventListener('input', () => {
      if (rumLbl) rumLbl.textContent = `Strength ${rumSlider.value}%`;
    });
    document.getElementById('btnCtrlRumble')?.addEventListener('click', async () => {
      const pct = parseInt(rumSlider?.value || '75', 10);
      const val = Math.round((pct / 100) * 255);
      const res = await fetch('/api/controller/rumble', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ left: val, right: val }),
      }).then((r) => r.json()).catch(() => ({ ok: false }));
      if (feedback) feedback.textContent = res.ok ? 'Rumble pulse sent!' : `Error: ${res.error || 'failed'}`;
    });

    document.getElementById('ctrlAudioReactive')?.addEventListener('change', async (ev) => {
      await fetch('/api/controller/power', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ audioReactive: ev.target.checked }),
      }).catch(() => {});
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

    syncPreviewFromPickers();
    pollController();
    setInterval(pollController, 90);
  });
})();
