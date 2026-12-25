/* RC7: apply the last resolved theme before the first paint (avoids a
   light/dark flash when the saved preference differs from the OS theme).
   Keys are written by applyTheme() in app.js; if storage is blocked the
   system preference is used and applyTheme() corrects it after bootstrap. */
(function () {
  try {
    var r = localStorage.getItem('dsm-theme-resolved');
    if (r !== 'light' && r !== 'dark') {
      r = (window.matchMedia && window.matchMedia('(prefers-color-scheme: light)').matches) ? 'light' : 'dark';
    }
    document.documentElement.dataset.theme = r;
  } catch (e) { /* storage unavailable: keep the markup default */ }
})();
