/**
 * EvoFox Ronin App — Theme Switcher & Persistence
 * Runs early to avoid any white flash, and binds sidebar swatch controls on DOMContentLoaded.
 */
(function () {
  const STORAGE_KEY = 'evofox_ronin_theme';
  const DEFAULT_THEME = 'dark-lime';

  const THEMES = [
    { id: 'dark-lime', label: 'Obsidian', bg: '#0c0e12', accent: '#d6ff36', meta: '#0c0e12' },
    { id: 'dark-cyan', label: 'Cyber Cyan', bg: '#090d14', accent: '#38bdf8', meta: '#090d14' },
    { id: 'dark-crimson', label: 'Crimson', bg: '#0e0a0c', accent: '#ff4d6d', meta: '#0e0a0c' },
    { id: 'dark-violet', label: 'Amethyst', bg: '#0c0a14', accent: '#a78bfa', meta: '#0c0a14' },
    { id: 'light', label: 'Light Lime', bg: '#f7f8f4', accent: '#d6ff36', meta: '#f7f8f4' },
  ];

  function getSavedTheme() {
    try {
      const saved = localStorage.getItem(STORAGE_KEY);
      if (saved && THEMES.some((t) => t.id === saved)) return saved;
    } catch (_) {}
    return DEFAULT_THEME;
  }

  function applyTheme(themeId, persist = true) {
    const theme = THEMES.find((t) => t.id === themeId) || THEMES[0];
    if (theme.id === 'light') {
      document.documentElement.removeAttribute('data-theme');
    } else {
      document.documentElement.setAttribute('data-theme', theme.id);
    }

    const metaTheme = document.querySelector('meta[name="theme-color"]');
    if (metaTheme) metaTheme.setAttribute('content', theme.meta);
    const metaScheme = document.querySelector('meta[name="color-scheme"]');
    if (metaScheme) metaScheme.setAttribute('content', theme.id === 'light' ? 'light' : 'dark');

    if (persist) {
      try {
        localStorage.setItem(STORAGE_KEY, theme.id);
      } catch (_) {}
      if (typeof window.__evofoxRustLog === 'function') {
        window.__evofoxRustLog('info', `Theme switched to ${theme.label} (${theme.id})`);
      }
    }

    const labelEl = document.getElementById('themeSwitcherName');
    if (labelEl) labelEl.textContent = theme.label;

    document.querySelectorAll('.theme-swatch').forEach((btn) => {
      btn.setAttribute('aria-pressed', btn.dataset.themeId === theme.id ? 'true' : 'false');
    });
  }

  // Apply immediately before first paint
  applyTheme(getSavedTheme(), false);

  document.addEventListener('DOMContentLoaded', () => {
    const container = document.getElementById('themeSwatches');
    if (!container) return;

    const current = getSavedTheme();
    container.innerHTML = '';

    for (const t of THEMES) {
      const btn = document.createElement('button');
      btn.type = 'button';
      btn.className = 'theme-swatch';
      btn.dataset.themeId = t.id;
      btn.title = t.label;
      btn.setAttribute('aria-label', `Switch to ${t.label} theme`);
      btn.setAttribute('aria-pressed', t.id === current ? 'true' : 'false');
      btn.style.background = t.bg;

      const dot = document.createElement('span');
      dot.className = 'theme-swatch-dot';
      dot.style.background = t.accent;
      btn.appendChild(dot);

      btn.addEventListener('click', () => applyTheme(t.id, true));
      container.appendChild(btn);
    }

    applyTheme(current, false);
  });

  window.__evofoxSetTheme = applyTheme;
})();
