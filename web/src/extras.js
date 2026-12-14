/**
 * EvoFox Ronin App — Automated Disk Backups & Game/App Auto-Switch UI
 */
(function () {
  let autoBackupTimer = null;
  let currentRules = { enabled: false, defaultProfile: 'default', rules: [] };
  let matchedProcess = null;

  async function apiGet(path) {
    const res = await fetch(path);
    return await res.json();
  }

  async function apiPost(path, data) {
    const res = await fetch(path, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(data),
    });
    return await res.json();
  }

  async function pushBackup(reason = 'auto') {
    if (!window.__evofoxApp) return;
    try {
      const snap = window.__evofoxApp.getSnapshot();
      await apiPost(`/api/backups?reason=${reason}`, snap);
      await refreshBackupsList();
    } catch (e) {
      console.warn('[Backup]', e);
    }
  }

  function scheduleAutoBackup() {
    clearTimeout(autoBackupTimer);
    autoBackupTimer = setTimeout(() => pushBackup('auto'), 1500);
  }

  function formatBytes(n) {
    if (n < 1024) return `${n} B`;
    return `${(n / 1024).toFixed(1)} KB`;
  }

  function formatTime(ms) {
    if (!ms) return '';
    return new Date(ms).toLocaleString();
  }

  async function refreshBackupsList() {
    const listEl = document.getElementById('autoBackupList');
    const dirEl = document.getElementById('autoBackupDir');
    if (!listEl) return;

    try {
      const data = await apiGet('/api/backups');
      if (dirEl && data.dir) dirEl.textContent = data.dir;
      const backups = data.backups || [];
      if (backups.length === 0) {
        listEl.innerHTML = '<div class="extra-empty">No disk backups yet. Any change or clicking Backup Now creates one.</div>';
        return;
      }

      listEl.innerHTML = '';
      for (const b of backups.slice(0, 8)) {
        const row = document.createElement('div');
        row.className = 'extra-row';
        row.innerHTML = `
          <div class="extra-row-info">
            <strong class="text-mono">${b.filename}</strong>
            <span>${formatTime(b.modifiedMs)} · ${formatBytes(b.size)}</span>
          </div>
          <button type="button" class="btn-action-secondary extra-row-btn">Restore</button>
        `;
        row.querySelector('button').addEventListener('click', async () => {
          try {
            const snap = await apiGet(`/api/backups/${encodeURIComponent(b.filename)}`);
            window.__evofoxApp?.restoreSnapshot(snap);
          } catch (e) {
            console.error('Restore failed:', e);
          }
        });
        listEl.appendChild(row);
      }
    } catch (_) {}
  }

  function populateProfileSelects() {
    if (!window.__evofoxApp) return;
    const profiles = window.__evofoxApp.getProfiles();
    for (const id of ['autoSwitchDefaultProfile', 'autoSwitchRuleProfile']) {
      const sel = document.getElementById(id);
      if (!sel) continue;
      const prev = sel.value;
      sel.innerHTML = '';
      for (const p of profiles) {
        const opt = document.createElement('option');
        opt.value = p.id;
        opt.textContent = p.name;
        sel.appendChild(opt);
      }
      if (id === 'autoSwitchDefaultProfile' && currentRules.defaultProfile) {
        sel.value = currentRules.defaultProfile;
      } else if (prev && profiles.some((p) => p.id === prev)) {
        sel.value = prev;
      }
    }
  }

  function renderRules() {
    const toggle = document.getElementById('autoSwitchEnabled');
    const defSel = document.getElementById('autoSwitchDefaultProfile');
    const listEl = document.getElementById('autoSwitchRulesList');
    const statusEl = document.getElementById('autoSwitchStatusBadge');
    if (!listEl) return;

    if (toggle) toggle.checked = !!currentRules.enabled;
    populateProfileSelects();
    if (defSel && currentRules.defaultProfile) defSel.value = currentRules.defaultProfile;

    if (statusEl) {
      if (!currentRules.enabled) {
        statusEl.textContent = 'Disabled';
      } else if (matchedProcess) {
        statusEl.textContent = `Active: ${matchedProcess}`;
      } else {
        statusEl.textContent = 'Watching /proc';
      }
    }

    const profiles = window.__evofoxApp ? window.__evofoxApp.getProfiles() : [];
    const nameOf = (id) => profiles.find((p) => p.id === id)?.name || id;

    if (!currentRules.rules || currentRules.rules.length === 0) {
      listEl.innerHTML = '<div class="extra-empty">No app/game rules yet. Add a process name like <code>steam</code>, <code>sekiro</code>, or <code>code</code>.</div>';
      return;
    }

    listEl.innerHTML = '';
    currentRules.rules.forEach((rule, idx) => {
      const isActive = matchedProcess && matchedProcess.toLowerCase() === rule.process.toLowerCase();
      const row = document.createElement('div');
      row.className = 'extra-row' + (isActive ? ' is-matched' : '');
      row.innerHTML = `
        <div class="extra-row-info">
          <strong class="text-mono">${rule.process}</strong>
          <span>→ ${nameOf(rule.profile)}${isActive ? ' (running)' : ''}</span>
        </div>
        <button type="button" class="btn-action-secondary extra-row-btn">Remove</button>
      `;
      row.querySelector('button').addEventListener('click', async () => {
        currentRules.rules.splice(idx, 1);
        await saveRules();
      });
      listEl.appendChild(row);
    });
  }

  async function loadRules() {
    try {
      const data = await apiGet('/api/rules');
      if (data.ok && data.rules) {
        currentRules = data.rules;
        matchedProcess = data.matchedProcess || null;
        renderRules();
      }
    } catch (_) {}
  }

  async function saveRules() {
    try {
      const data = await apiPost('/api/rules', currentRules);
      if (data.ok && data.rules) {
        currentRules = data.rules;
        renderRules();
      }
    } catch (e) {
      console.error('Save rules failed:', e);
    }
  }

  document.addEventListener('DOMContentLoaded', () => {
    const btnBackupNow = document.getElementById('btnBackupNow');
    btnBackupNow?.addEventListener('click', () => pushBackup('manual'));

    const toggle = document.getElementById('autoSwitchEnabled');
    toggle?.addEventListener('change', () => {
      currentRules.enabled = toggle.checked;
      saveRules();
    });

    const defSel = document.getElementById('autoSwitchDefaultProfile');
    defSel?.addEventListener('change', () => {
      currentRules.defaultProfile = defSel.value;
      saveRules();
    });

    const btnAddRule = document.getElementById('btnAddAutoSwitchRule');
    const procInput = document.getElementById('autoSwitchRuleProcess');
    const profSel = document.getElementById('autoSwitchRuleProfile');
    btnAddRule?.addEventListener('click', () => {
      const proc = (procInput?.value || '').trim();
      const prof = profSel?.value || 'default';
      if (!proc) return;
      currentRules.rules = currentRules.rules.filter(
        (r) => r.process.toLowerCase() !== proc.toLowerCase()
      );
      currentRules.rules.push({ process: proc, profile: prof });
      if (procInput) procInput.value = '';
      saveRules();
    });

    // Listen for state changes to auto-backup profiles & keymaps to disk
    window.addEventListener('evofox:stateChanged', () => {
      populateProfileSelects();
      scheduleAutoBackup();
    });

    // Listen for Rust watcher auto-switch events
    window.addEventListener('evofox:autoswitch', (ev) => {
      const { profile, process } = ev.detail || {};
      matchedProcess = process || null;
      if (profile && window.__evofoxApp) {
        window.__evofoxApp.applyProfile(profile, process);
      }
      renderRules();
    });

    // Initial sync after app.js finishes initializing
    setTimeout(() => {
      populateProfileSelects();
      refreshBackupsList();
      loadRules();
      loadSmartConfig();
      pushBackup('auto');
    }, 800);

    // Quick Zone Painters (Custom RGB)
    const ZONES = {
      wasd: ['W', 'A', 'S', 'D'],
      fps: ['W', 'A', 'S', 'D', 'Q', 'E', 'R', 'F', '1', '2', '3', '4', 'Space', 'Shift', 'Ctrl'],
      moba: ['Q', 'W', 'E', 'R', 'D', 'F', 'B', '1', '2', '3', '4', '5', '6'],
      arrows: ['↑', '↓', '←', '→'],
      frow: ['ESC', 'F1', 'F2', 'F3', 'F4', 'F5', 'F6', 'F7', 'F8', 'F9', 'F10', 'F11', 'F12'],
      numbers: ['1', '2', '3', '4', '5', '6', '7', '8', '9', '0'],
      mods: ['Tab', 'Caps', 'Shift', 'R-Shift', 'Ctrl', 'Win', 'Alt', 'R-Alt', 'Fn', 'Enter', 'Backspace'],
    };

    document.getElementById('customRgbZones')?.addEventListener('click', (ev) => {
      const btn = ev.target.closest('[data-zone]');
      if (!btn || !window.__evofoxApp) return;
      const z = btn.dataset.zone;
      if (z === 'clear') {
        window.__evofoxApp.clearCustomRgb();
      } else if (ZONES[z]) {
        window.__evofoxApp.paintZone(ZONES[z]);
      }
    });

    // Smart Automation & Power toggles
    let smartCfg = {
      batterySaver: true,
      batteryThreshold: 25,
      lowBatteryAlerts: true,
      lockScreenSync: true,
      audioVisualizer: false,
      audioGain: 38,
      audioPalette: 'neon',
      autostart: false,
    };

    async function loadSmartConfig() {
      try {
        const res = await apiGet('/api/smart');
        if (res.ok && res.smart) {
          smartCfg = res.smart;
          syncSmartCheckboxes();
        }
      } catch (_) {}
    }

    function syncSmartCheckboxes() {
      const bind = (id, val) => {
        const el = document.getElementById(id);
        if (el) el.checked = !!val;
      };
      bind('smartBatterySaver', smartCfg.batterySaver);
      bind('smartLowBattAlerts', smartCfg.lowBatteryAlerts);
      bind('smartLockSync', smartCfg.lockScreenSync);
      bind('smartAudioViz', smartCfg.audioVisualizer);
      bind('smartAutostart', smartCfg.autostart);
      const gainEl = document.getElementById('smartAudioGain');
      const gainLbl = document.getElementById('smartAudioGainLabel');
      const palEl = document.getElementById('smartAudioPalette');
      if (gainEl && smartCfg.audioGain) gainEl.value = String(smartCfg.audioGain);
      if (gainLbl && smartCfg.audioGain) gainLbl.textContent = `Gain ${smartCfg.audioGain}`;
      if (palEl && smartCfg.audioPalette) palEl.value = smartCfg.audioPalette;
    }

    async function saveSmartConfig() {
      try {
        const res = await apiPost('/api/smart', smartCfg);
        if (res.ok && res.smart) {
          smartCfg = res.smart;
          syncSmartCheckboxes();
        }
      } catch (e) {
        console.error('[Smart]', e);
      }
    }

    const bindSmartToggle = (id, key) => {
      const el = document.getElementById(id);
      el?.addEventListener('change', () => {
        smartCfg[key] = el.checked;
        if (key === 'audioVisualizer' && el.checked && ambientRunning) {
          stopAmbientSync();
        }
        saveSmartConfig();
      });
    };
    bindSmartToggle('smartBatterySaver', 'batterySaver');
    bindSmartToggle('smartLowBattAlerts', 'lowBatteryAlerts');
    bindSmartToggle('smartLockSync', 'lockScreenSync');
    bindSmartToggle('smartAudioViz', 'audioVisualizer');
    bindSmartToggle('smartAutostart', 'autostart');

    document.getElementById('smartAudioGain')?.addEventListener('input', (ev) => {
      smartCfg.audioGain = parseInt(ev.target.value, 10) || 38;
      const lbl = document.getElementById('smartAudioGainLabel');
      if (lbl) lbl.textContent = `Gain ${smartCfg.audioGain}`;
    });
    document.getElementById('smartAudioGain')?.addEventListener('change', () => saveSmartConfig());
    document.getElementById('smartAudioPalette')?.addEventListener('change', (ev) => {
      smartCfg.audioPalette = ev.target.value || 'neon';
      saveSmartConfig();
    });

    // Ambient Screen Sync (live 16x6 screen sampler via native getDisplayMedia)
    let ambientRunning = false;
    let ambientStream = null;
    let ambientTimer = null;
    let ambientBusy = false;

    const btnAmbient = document.getElementById('btnToggleAmbient');
    const ambientStatus = document.getElementById('ambientSyncStatus');
    const ambientBar = document.getElementById('ambientPreviewBar');

    async function stopAmbientSync() {
      ambientRunning = false;
      clearInterval(ambientTimer);
      ambientTimer = null;
      if (ambientStream) {
        ambientStream.getTracks().forEach((t) => t.stop());
        ambientStream = null;
      }
      if (btnAmbient) btnAmbient.textContent = 'Start';
      if (ambientStatus) ambientStatus.textContent = 'Mirror dominant screen colors to your keyboard';
      if (ambientBar) ambientBar.hidden = true;
      try {
        await window.__evofoxApp?.restoreBacklight();
      } catch (_) {}
    }

    async function startAmbientSync() {
      if (!navigator.mediaDevices || !navigator.mediaDevices.getDisplayMedia) {
        if (ambientStatus) ambientStatus.textContent = 'Screen capture is not available in this browser.';
        return;
      }
      try {
        // Turn off audio visualizer if running so they don't fight over per-key RGB
        if (smartCfg.audioVisualizer) {
          smartCfg.audioVisualizer = false;
          await saveSmartConfig();
        }
        await window.__evofoxApp?.initAmbientMode();
        ambientStream = await navigator.mediaDevices.getDisplayMedia({
          video: { width: { ideal: 32 }, height: { ideal: 18 }, frameRate: { ideal: 8 } },
          audio: false,
        });
        const video = document.createElement('video');
        video.srcObject = ambientStream;
        video.muted = true;
        await video.play();

        const canvas = document.createElement('canvas');
        canvas.width = 16;
        canvas.height = 6;
        const ctx = canvas.getContext('2d', { willReadFrequently: true });
        const layout = window.__evofoxApp?.getLayout() || [];

        ambientRunning = true;
        if (btnAmbient) btnAmbient.textContent = 'Stop';
        if (ambientStatus) ambientStatus.textContent = 'Streaming live screen colors (~6 FPS)…';
        if (ambientBar) ambientBar.hidden = false;

        ambientStream.getVideoTracks()[0]?.addEventListener('ended', stopAmbientSync);

        const prevRgb = new Float32Array(324);
        const boostSlider = document.getElementById('ambientBoostSlider');
        const boostLabel = document.getElementById('ambientBoostLabel');
        let boostFactor = (parseInt(boostSlider?.value || '145', 10) || 145) / 100;

        boostSlider?.addEventListener('input', () => {
          boostFactor = parseInt(boostSlider.value, 10) / 100;
          if (boostLabel) boostLabel.textContent = `Vivid (${boostFactor.toFixed(1)}×)`;
        });

        function boostVivid(r, g, b) {
          // Lift brightness via gamma curve + boost saturation so dark screens stay vivid
          let rf = Math.pow(r / 255, 0.62);
          let gf = Math.pow(g / 255, 0.62);
          let bf = Math.pow(b / 255, 0.62);
          const avg = (rf + gf + bf) / 3;
          const sat = 1.55;
          rf = Math.max(0, Math.min(1, (avg + (rf - avg) * sat) * boostFactor));
          gf = Math.max(0, Math.min(1, (avg + (gf - avg) * sat) * boostFactor));
          bf = Math.max(0, Math.min(1, (avg + (bf - avg) * sat) * boostFactor));
          // Brightness floor so dark scenes still emit a gentle glow
          const peak = Math.max(rf, gf, bf);
          if (peak > 0.03 && peak < 0.45) {
            const scale = 0.45 / peak;
            rf = Math.min(1, rf * scale);
            gf = Math.min(1, gf * scale);
            bf = Math.min(1, bf * scale);
          }
          return [Math.round(rf * 255), Math.round(gf * 255), Math.round(bf * 255)];
        }

        ambientTimer = setInterval(async () => {
          if (!ambientRunning || ambientBusy || video.readyState < 2) return;
          ambientBusy = true;
          try {
            ctx.drawImage(video, 0, 0, 16, 6);
            const px = ctx.getImageData(0, 0, 16, 6).data;
            const rgb324 = new Uint8Array(324);

            // Compute left/mid/right preview gradient + per-key sampled & boosted RGB
            let lr = 0, lg = 0, lb = 0, mr = 0, mg = 0, mb = 0, rr = 0, rg = 0, rb = 0;
            for (const k of layout) {
              const cx = Math.max(0, Math.min(15, Math.round(k.x)));
              const cy = Math.max(0, Math.min(5, k.row));
              const p = (cy * 16 + cx) * 4;
              const [vr, vg, vb] = boostVivid(px[p], px[p + 1], px[p + 2]);
              const base = k.index * 3;
              if (base + 2 < rgb324.length) {
                // Smooth temporal blend (55% new, 45% previous)
                prevRgb[base] = prevRgb[base] * 0.45 + vr * 0.55;
                prevRgb[base + 1] = prevRgb[base + 1] * 0.45 + vg * 0.55;
                prevRgb[base + 2] = prevRgb[base + 2] * 0.45 + vb * 0.55;
                rgb324[base] = Math.round(prevRgb[base]);
                rgb324[base + 1] = Math.round(prevRgb[base + 1]);
                rgb324[base + 2] = Math.round(prevRgb[base + 2]);
              }
              if (cx < 5) { lr += vr; lg += vg; lb += vb; }
              else if (cx < 11) { mr += vr; mg += vg; mb += vb; }
              else { rr += vr; rg += vg; rb += vb; }
            }

            if (ambientBar) {
              const c1 = `rgb(${Math.round(lr / 25)},${Math.round(lg / 25)},${Math.round(lb / 25)})`;
              const c2 = `rgb(${Math.round(mr / 30)},${Math.round(mg / 30)},${Math.round(mb / 30)})`;
              const c3 = `rgb(${Math.round(rr / 24)},${Math.round(rg / 24)},${Math.round(rb / 24)})`;
              ambientBar.style.background = `linear-gradient(90deg, ${c1}, ${c2}, ${c3})`;
            }

            await window.__evofoxApp?.sendAmbientFrame(rgb324);
          } catch (_) {
          } finally {
            ambientBusy = false;
          }
        }, 160);
      } catch (e) {
        await stopAmbientSync();
      }
    }

    btnAmbient?.addEventListener('click', () => {
      if (ambientRunning) stopAmbientSync();
      else startAmbientSync();
    });

    // Chroma Studio Software RGB Effects (Rust Engine)
    let activeChromaEffect = null;
    let chromaSpeed = 3;

    function renderChromaUI() {
      const statusEl = document.getElementById('chromaEffectStatus');
      const spdLbl = document.getElementById('chromaSpeedLabel');
      const spdSlider = document.getElementById('chromaSpeedSlider');
      if (statusEl) statusEl.textContent = activeChromaEffect ? `Live: ${activeChromaEffect.replace('_', ' ')}` : 'Hardware Mode';
      if (spdLbl) spdLbl.textContent = `Level ${chromaSpeed}`;
      if (spdSlider) spdSlider.value = String(chromaSpeed);
      document.querySelectorAll('#chromaEffectButtons [data-effect]').forEach((btn) => {
        const isOn = btn.dataset.effect === activeChromaEffect;
        btn.classList.toggle('btn-action-primary', isOn);
        btn.classList.toggle('btn-action-secondary', !isOn);
      });
    }

    async function loadChromaState() {
      try {
        const res = await apiGet('/api/effects');
        if (res.ok) {
          activeChromaEffect = res.active || null;
          chromaSpeed = res.speed || 3;
          renderChromaUI();
        }
      } catch (_) {}
    }

    async function applyChromaEffect(effect, speed) {
      try {
        if (effect && effect !== 'off') {
          if (ambientRunning) await stopAmbientSync();
          if (smartCfg.audioVisualizer) {
            smartCfg.audioVisualizer = false;
            await saveSmartConfig();
          }
        }
        const res = await apiPost('/api/effects', { effect: effect || 'off', speed });
        if (res.ok) {
          activeChromaEffect = res.active || null;
          chromaSpeed = res.speed || 3;
          renderChromaUI();
        }
      } catch (e) {
        console.error('[Chroma]', e);
      }
    }

    document.getElementById('chromaEffectButtons')?.addEventListener('click', (ev) => {
      const btn = ev.target.closest('[data-effect]');
      if (!btn) return;
      applyChromaEffect(btn.dataset.effect, chromaSpeed);
    });

    document.getElementById('chromaSpeedSlider')?.addEventListener('input', (ev) => {
      chromaSpeed = parseInt(ev.target.value, 10) || 3;
      const spdLbl = document.getElementById('chromaSpeedLabel');
      if (spdLbl) spdLbl.textContent = `Level ${chromaSpeed}`;
    });

    document.getElementById('chromaSpeedSlider')?.addEventListener('change', (ev) => {
      chromaSpeed = parseInt(ev.target.value, 10) || 3;
      if (activeChromaEffect) {
        applyChromaEffect(activeChromaEffect, chromaSpeed);
      }
    });

    setTimeout(loadChromaState, 700);
  });
})();
