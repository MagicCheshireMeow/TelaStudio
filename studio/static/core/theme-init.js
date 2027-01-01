/* Theme/skin early init (CSP: external script instead of inline <script> so Tauri does not add script hashes that would disable 'unsafe-inline' for legacy inline handlers). */
(() => {
  try {
    const pref = localStorage.getItem('tela.ui.theme') || 'light';
    const dark = pref === 'dark' || (pref === 'auto' && window.matchMedia && window.matchMedia('(prefers-color-scheme: dark)').matches);
    if (dark) document.documentElement.setAttribute('data-theme', 'dark');
  } catch {}
})();
(() => {
  try {
    const stored = localStorage.getItem('tela.ui.skin');
    document.documentElement.dataset.skin = stored === 'instrument-desk' ? 'instrument-desk' : 'precision';
  } catch {
    document.documentElement.dataset.skin = 'precision';
  }
})();
