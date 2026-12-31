/* ==========================================================================
   Just4Sense OS — PlayStation-like shell (optional second UI variant).
   Loaded as a trusted static asset; active only when app.ui_variant is
   "playstation". The default lightweight "classic" shell is untouched.
   ========================================================================== */
(function () {
  'use strict';

  var TILE_DEFS = [
    { id: 'gamepad', screen: 'gamepad', icon: 'gamepad', ru: 'Геймпад', en: 'Gamepad' },
    { id: 'audio', screen: 'audio', icon: 'audio', ru: 'Аудио', en: 'Audio' },
    { id: 'electronika', screen: 'electronika', icon: 'game', ru: 'Электроника', en: 'Elektronika' },
    { id: 'profiles', screen: 'profiles', icon: 'profiles', ru: 'Профили', en: 'Profiles' },
    { id: 'look', screen: 'system', sysTab: 'look', icon: 'look', ru: 'Оформление', en: 'Appearance' },
    { id: 'system', screen: 'system', icon: 'system', ru: 'Система', en: 'System' }
  ];

  var ICONS = {
    gamepad: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M7 8h10a4 4 0 0 1 3.9 3.2l.8 4.2A2.4 2.4 0 0 1 19.3 18a2.5 2.5 0 0 1-2.2-1.3L16 14.5H8L6.9 16.7A2.5 2.5 0 0 1 4.7 18a2.4 2.4 0 0 1-2.4-2.6l.8-4.2A4 4 0 0 1 7 8Z"/><path d="M7.5 11v2.4M6.3 12.2h2.4M15.2 11.3h.1M17.4 13h.1"/></svg>',
    audio: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M5 14v-2a7 7 0 0 1 14 0v2"/><path d="M5 13.5h2.2v5H6a2 2 0 0 1-2-2v-1a2 2 0 0 1 2-2ZM19 13.5h-2.2v5H18a2 2 0 0 0 2-2v-1a2 2 0 0 0-2-2Z"/><path d="M9 20h1.5a2 2 0 0 0 2-2v-1"/></svg>',
    game: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="3.5" y="6" width="17" height="12" rx="2.5"/><path d="M8 10v4M6 12h4M15 11h.1M17.5 13.2h.1"/></svg>',
    profiles: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="12" cy="8" r="3.4"/><path d="M5.2 19.2a6.8 6.8 0 0 1 13.6 0"/></svg>',
    look: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M12 3.5a8.5 8.5 0 1 0 0 17c1.5 0 2.3-.9 2.3-2 0-1.1-.8-1.7-.8-2.7 0-1 .8-1.6 2-1.6h1.2A3.8 3.8 0 0 0 20.5 10c0-3.8-3.8-6.5-8.5-6.5Z"/><circle cx="8" cy="10" r="1"/><circle cx="11.5" cy="7.5" r="1"/><circle cx="15.2" cy="9.3" r="1"/></svg>',
    system: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="12" cy="12" r="3.2"/><path d="M12 3.5v2.2M12 18.3v2.2M3.5 12h2.2M18.3 12h2.2M6 6l1.6 1.6M16.4 16.4 18 18M18 6l-1.6 1.6M7.6 16.4 6 18"/></svg>'
  };

  var S = {
    variant: 'classic',
    phase: 'classic',
    bootedOnce: false,
    overlay: null,
    splashEl: null,
    splashLabel: null,
    bootSkipped: false,
    bootCount: 0,
    splashCount: 0,
    skipCount: 0,
    suspendCount: 0,
    resumeCount: 0,
    bootTimer: 0,
    splashTimer: 0,
    suspendTimer: 0,
    resumeTimer: 0,
    lastPreset: 'wave-bloom',
    lastSplashPreset: 'ring-pulse',
    bootDurationMs: 1200,
    splashDurationMs: 900,
    currentTile: '',
    activeTile: 0,
    raf: 0,
    lastFrameTs: 0,
    frameSamples: [],
    frameAvg: 16.7,
    slowStreak: 0,
    perfLevel: 0,
    minPerfLevel: 0,
    lastUpgradeTs: 0,
    govClock: 0,
    visFrames: 0,
    visCanvas: null,
    visCtx: null,
    visW: 0,
    visH: 0,
    staticDrawn: false,
    tickTimer: 0,
    lastNowSig: '',
    lastLang: '',
    gesture: false,
    screen: ''
  };

  function isEn() {
    try { return !!(window.DSM_I18N && typeof window.DSM_I18N.getLang === 'function' && window.DSM_I18N.getLang() === 'en'); } catch (_) { return false; }
  }
  function app() { return window.DSMApp || null; }
  function appState() { try { var a = app(); return a && a.state ? a.state() : null; } catch (_) { return null; } }
  function clamp(v, a, b) { return v < a ? a : (v > b ? b : v); }
  function reducedMotion() { try { return !!(window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches); } catch (_) { return false; } }
  function t(ru, en) { return isEn() ? en : ru; }
  function el(id) { return document.getElementById(id); }
  function safePreset(v, fallback) {
    var allowed = ['minimal', 'wave-bloom', 'ring-pulse', 'aurora-veil', 'sunset-bloom', 'prism'];
    return (typeof v === 'string' && allowed.indexOf(v) >= 0) ? v : fallback;
  }

  function skinState() {
    try { return (window.Skins && window.Skins.__test && typeof window.Skins.__test.state === 'function') ? window.Skins.__test.state() : null; } catch (_) { return null; }
  }
  function skinShell() {
    var st = skinState();
    return st && st.shell && typeof st.shell === 'object' ? st.shell : null;
  }
  function hasActiveSkin() {
    var st = skinState();
    return !!(st && st.activeId && st.activeId !== 'default');
  }
  function playShellSound(kind) {
    var st = appState();
    var cfg = st && st.config && st.config.app ? st.config.app : {};
    if (cfg.ui_skin_sounds === false) return;
    if (!hasActiveSkin()) return;
    try {
      if (window.Skins && typeof window.Skins.playHook === 'function') window.Skins.playHook(kind, kind, 0);
      else if (window.Skins && typeof window.Skins.hook === 'function') window.Skins.hook(kind, kind, 0);
    } catch (_) { /* ignore */ }
  }
  function playHook(name, fallback) {
    try { if (window.Skins && typeof window.Skins.hook === 'function') window.Skins.hook(name, fallback || name, 0); } catch (_) { /* ignore */ }
  }

  /* ---------------------------------------------------------------------- *
   *  Shell overlays: boot / splash
   * ---------------------------------------------------------------------- */

  function ensureOverlays() {
    if (S.overlay && document.body.contains(S.overlay)) return;
    var boot = document.createElement('div');
    boot.id = 'shell-boot';
    boot.className = 'shell-overlay shell-boot';
    boot.hidden = true;
    boot.setAttribute('role', 'status');
    boot.setAttribute('aria-live', 'polite');
    boot.setAttribute('aria-label', t('Запуск оболочки', 'Shell startup'));
    boot.innerHTML =
      '<div class="shell-boot-bg" aria-hidden="true"></div>' +
      '<div id="shell-boot-art" class="shell-boot-art" data-boot-preset="wave-bloom" aria-hidden="true">' +
        '<span class="sb-ring sb-ring-a"></span><span class="sb-ring sb-ring-b"></span>' +
        '<span class="sb-core"></span><span class="sb-logo" id="shell-boot-logo"></span>' +
      '</div>' +
      '<div class="shell-boot-word">Just4Sense OS</div>' +
      '<div class="shell-boot-sub" id="shell-boot-sub">' + t('Загрузка сцены…', 'Loading scene…') + '</div>' +
      '<button type="button" class="shell-skip" id="shell-boot-skip">' + t('Пропустить', 'Skip') + '</button>';
    document.body.appendChild(boot);
    var splash = document.createElement('div');
    splash.id = 'shell-splash';
    splash.className = 'shell-overlay shell-splash';
    splash.hidden = true;
    splash.setAttribute('role', 'status');
    splash.setAttribute('aria-live', 'polite');
    splash.innerHTML =
      '<div class="shell-splash-art" id="shell-splash-art" data-splash-preset="ring-pulse" aria-hidden="true">' +
        '<span class="ss-ring ss-ring-a"></span><span class="ss-ring ss-ring-b"></span><span class="ss-core"></span>' +
      '</div>' +
      '<div class="shell-splash-label" id="shell-splash-label">' + t('Активация оформления…', 'Activating appearance…') + '</div>';
    document.body.appendChild(splash);
    S.overlay = boot;
    S.splashEl = splash;
    S.splashLabel = el('shell-splash-label');
    boot.addEventListener('click', function (ev) {
      if (ev.target && ev.target.closest && ev.target.closest('#shell-boot-skip')) { ev.preventDefault(); skipBoot(); return; }
      if (ev.target === boot || (ev.target && ev.target.closest && ev.target.closest('.shell-boot-art, .shell-boot-word, .shell-boot-sub'))) skipBoot();
    });
    splash.addEventListener('click', function () { skipBoot(); });
  }

  function hideOverlays() {
    if (S.overlay) { S.overlay.hidden = true; S.overlay.dataset.state = ''; }
    if (S.splashEl) { S.splashEl.hidden = true; S.splashEl.dataset.state = ''; }
  }

  function setPhase(phase) {
    S.phase = phase;
    if (document.body) document.body.setAttribute('data-shell-phase', phase);
  }

  function clearBootTimers() {
    if (S.bootTimer) { clearTimeout(S.bootTimer); S.bootTimer = 0; }
    if (S.splashTimer) { clearTimeout(S.splashTimer); S.splashTimer = 0; }
  }

  function emit(trigger, data) {
    try { if (window.Skins && typeof window.Skins.fire === 'function') window.Skins.fire(trigger, data || {}); } catch (_) { /* ignore */ }
  }

  function startBootScenario(opts) {
    if (S.variant !== 'playstation') return false;
    opts = opts || {};
    ensureOverlays();
    clearBootTimers();
    var sh = skinShell();
    var boot = sh && sh.boot ? sh.boot : {};
    var splash = sh && sh.splash ? sh.splash : {};
    var bootMs = Number(opts.bootMs);
    if (!isFinite(bootMs) || bootMs <= 0) bootMs = Number(boot.duration_ms);
    if (!isFinite(bootMs) || bootMs <= 0) bootMs = 1200;
    bootMs = clamp(bootMs, 80, 4000);
    var splashMs = Number(opts.splashMs);
    if (!isFinite(splashMs) || splashMs <= 0) splashMs = Number(splash.duration_ms);
    if (!isFinite(splashMs) || splashMs <= 0) splashMs = 900;
    splashMs = clamp(splashMs, 80, 4000);
    if (reducedMotion() && !opts.forceTiming) { bootMs = 300; splashMs = 300; }
    S.bootDurationMs = Math.round(bootMs);
    S.splashDurationMs = Math.round(splashMs);
    S.lastPreset = safePreset(boot.preset, 'wave-bloom');
    S.lastSplashPreset = safePreset(splash.preset, 'ring-pulse');
    S.bootSkipped = false;
    S.bootCount++;
    S.lastFrameTs = 0;
    setPhase('booting');
    S.overlay.hidden = false;
    S.overlay.dataset.state = 'in';
    var art = el('shell-boot-art');
    if (art) art.setAttribute('data-boot-preset', S.lastPreset);
    var sub = el('shell-boot-sub');
    if (sub) sub.textContent = t('Загрузка сцены…', 'Loading scene…');
    var skipBtn = el('shell-boot-skip');
    if (skipBtn) skipBtn.textContent = t('Пропустить', 'Skip');
    if (S.overlay) S.overlay.setAttribute('aria-label', t('Запуск оболочки', 'Shell startup'));
    emit('boot-enter', { preset: S.lastPreset });
    if (!opts.silent) playShellSound('power-on');
    S.bootTimer = setTimeout(function () {
      S.bootTimer = 0;
      if (S.phase !== 'booting' || S.variant !== 'playstation') return;
      startSplashPhase(splashMs, false);
    }, bootMs);
    return true;
  }

  function startSplashPhase(durationMs, transition) {
    ensureOverlays();
    clearBootTimers();
    var sh = skinShell();
    var splash = sh && sh.splash ? sh.splash : {};
    S.lastSplashPreset = transition ? safePreset(splash.preset, 'ring-pulse') : safePreset(S.lastSplashPreset || splash.preset, 'ring-pulse');
    S.splashDurationMs = Math.round(clamp(isFinite(Number(durationMs)) ? Number(durationMs) : 900, 80, 4000));
    if (reducedMotion()) S.splashDurationMs = 300;
    S.splashCount++;
    setPhase('splash');
    if (S.overlay) S.overlay.hidden = true;
    S.splashEl.hidden = false;
    S.splashEl.dataset.state = 'in';
    var art = el('shell-splash-art');
    if (art) art.setAttribute('data-splash-preset', S.lastSplashPreset);
    if (S.splashLabel) S.splashLabel.textContent = t('Активация оформления…', 'Activating appearance…');
    if (!transition) emit('boot-exit', { preset: S.lastPreset });
    S.splashTimer = setTimeout(finishBoot, S.splashDurationMs);
  }

  function finishBoot() {
    clearBootTimers();
    hideOverlays();
    if (S.variant !== 'playstation') return;
    setPhase('ready');
    emit('splash-end', { preset: S.lastSplashPreset });
    S.staticDrawn = false;
    if (S.screen === 'simple') { startTick(); startLoop(); }
  }

  function skipBoot() {
    if (S.variant !== 'playstation') return false;
    if (S.phase !== 'booting' && S.phase !== 'splash' && S.phase !== 'powering-off') return false;
    var wasBoot = S.phase === 'booting';
    S.bootSkipped = true;
    S.skipCount++;
    clearBootTimers();
    hideOverlays();
    setPhase('ready');
    if (wasBoot) emit('boot-exit', { preset: S.lastPreset, skipped: true });
    emit('splash-end', { preset: S.lastSplashPreset, skipped: true });
    S.staticDrawn = false;
    if (S.screen === 'simple') { startTick(); startLoop(); }
    return true;
  }

  function startVariantTransition() {
    if (reducedMotion()) { setPhase('ready'); S.staticDrawn = false; return; }
    ensureOverlays();
    clearBootTimers();
    setPhase('powering-off');
    playShellSound('power-off');
    emit('splash-end', { preset: S.lastSplashPreset, transition: true });
    S.splashTimer = setTimeout(function () {
      S.splashTimer = 0;
      if (S.phase !== 'powering-off' || S.variant !== 'playstation') return;
      startSplashPhase(S.splashDurationMs || 900, true);
    }, 160);
  }

  /* ---------------------------------------------------------------------- *
   *  Suspend / resume (visibility / pagehide)
   * ---------------------------------------------------------------------- */

  function sleep() {
    if (S.variant !== 'playstation') return false;
    if (S.phase !== 'ready' && S.phase !== 'booting' && S.phase !== 'splash') return false;
    clearBootTimers();
    if (S.overlay) S.overlay.hidden = true;
    if (S.splashEl) S.splashEl.hidden = true;
    S.suspendCount++;
    setPhase('suspending');
    emit('suspend', {});
    playHook('back', 'suspend-down');
    if (S.suspendTimer) clearTimeout(S.suspendTimer);
    S.suspendTimer = setTimeout(function () {
      S.suspendTimer = 0;
      if (S.phase === 'suspending') setPhase('suspended');
    }, reducedMotion() ? 0 : 150);
    stopLoop();
    stopTick();
    return true;
  }

  function wake() {
    if (S.variant !== 'playstation') return false;
    if (S.phase !== 'suspended' && S.phase !== 'suspending') return false;
    if (S.suspendTimer) { clearTimeout(S.suspendTimer); S.suspendTimer = 0; }
    S.resumeCount++;
    setPhase('resuming');
    emit('resume', {});
    playHook('resume', 'resume-up');
    if (S.screen === 'simple') {
      startTick();
      startLoop();
    }
    if (S.resumeTimer) clearTimeout(S.resumeTimer);
    S.resumeTimer = setTimeout(function () {
      S.resumeTimer = 0;
      if (S.phase === 'resuming') setPhase('ready');
      S.staticDrawn = false;
    }, reducedMotion() ? 0 : 240);
    return true;
  }

  /* ---------------------------------------------------------------------- *
   *  Home: tiles, hero, widgets, visualizer
   * ---------------------------------------------------------------------- */

  function tileIconSvg(id) { return ICONS[id] || ICONS.system; }

  function buildHome() {
    var host = el('ps-home');
    if (!host) return null;
    if (host.dataset.built === '1') return host;
    var tilesHtml = '';
    for (var i = 0; i < TILE_DEFS.length; i++) {
      var d = TILE_DEFS[i];
      var label = isEn() ? d.en : d.ru;
      tilesHtml += '<button type="button" class="home-tile" role="button" data-home-tile="' + d.id + '" tabindex="' + (i === 0 ? '0' : '-1') + '" aria-label="' + label + '">' +
        '<span class="home-tile-icon" aria-hidden="true">' + tileIconSvg(d.icon) + '</span>' +
        '<span class="home-tile-copy"><span class="home-tile-title">' + label + '</span>' +
        '<span class="home-tile-sub" data-ps-tile-sub="' + d.id + '">—</span></span>' +
        '<span class="home-tile-chevron" aria-hidden="true">›</span></button>';
    }
    host.innerHTML =
      '<section class="ps-hero" id="home-hero" aria-label="' + t('Обзор', 'Overview') + '">' +
        '<div class="ps-hero-copy">' +
          '<div class="ps-hero-kicker">Just4Sense OS</div>' +
          '<div class="ps-hero-greeting" data-ps="greet">—</div>' +
          '<div class="ps-hero-time" id="ps-clock">--:--</div>' +
          '<div class="ps-hero-date" id="ps-date">—</div>' +
        '</div>' +
        '<div class="ps-hero-now">' +
          '<span class="ps-label">' + t('Сейчас играет', 'Now playing') + '</span>' +
          '<strong data-ps="now-title">—</strong>' +
          '<small data-ps="now-sub">—</small>' +
        '</div>' +
        '<div class="ps-hero-orbs" aria-hidden="true"><span></span><span></span><span></span></div>' +
      '</section>' +
      '<div class="ps-section-head"><h2>' + t('Быстрый доступ', 'Quick access') + '</h2>' +
        '<div class="ps-chips"><span class="ps-chip" id="ps-chip-conn">—</span><span class="ps-chip" id="ps-chip-batt">—</span></div>' +
      '</div>' +
      '<div class="ps-tiles-wrap"><div id="home-tiles" class="ps-tiles" role="group" aria-label="' + t('Разделы', 'Sections') + '">' + tilesHtml + '</div></div>' +
      '<div class="ps-widgets" id="home-widgets">' +
        '<div class="ps-widget" id="ps-widget-conn"><span class="ps-widget-k">' + t('Геймпад', 'Gamepad') + '</span><strong data-ps-w="conn">—</strong><small data-ps-w="conn-sub">—</small></div>' +
        '<div class="ps-widget" id="ps-widget-now"><span class="ps-widget-k">' + t('Сейчас играет', 'Now playing') + '</span><strong data-ps-w="now">—</strong><small data-ps-w="now-sub">—</small></div>' +
        '<div class="ps-widget" id="ps-widget-profile"><span class="ps-widget-k">' + t('Профиль', 'Profile') + '</span><strong data-ps-w="profile">—</strong><small data-ps-w="profile-sub">—</small></div>' +
        '<div class="ps-widget ps-visualizer-card" id="home-visualizer"><span class="ps-widget-k">' + t('Визуализатор', 'Visualizer') + '</span>' +
          '<canvas id="ps-visualizer" class="ps-visualizer" width="320" height="56" aria-hidden="true"></canvas>' +
          '<small id="ps-visualizer-meta" data-ps="perf">L0</small></div>' +
      '</div>';
    host.dataset.built = '1';
    S.visCanvas = el('ps-visualizer');
    S.visCtx = S.visCanvas && S.visCanvas.getContext ? S.visCanvas.getContext('2d') : null;
    S.visW = 320; S.visH = 56;
    // Keyboard roving + click delegation (wired once per host element).
    if (host.dataset.wired !== '1') {
      host.dataset.wired = '1';
      host.addEventListener('click', function (ev) {
        var tile = ev.target && ev.target.closest ? ev.target.closest('[data-home-tile]') : null;
        if (tile) { ev.preventDefault(); openTile(tile); }
      });
      host.addEventListener('keydown', function (ev) {
        var tile = ev.target && ev.target.closest ? ev.target.closest('[data-home-tile]') : null;
        if (!tile) return;
        var list = Array.prototype.slice.call(host.querySelectorAll('[data-home-tile]'));
        var idx = list.indexOf(tile);
        if (idx < 0) return;
        var next = idx;
        if (ev.key === 'ArrowRight' || ev.key === 'ArrowDown') next = (idx + 1) % list.length;
        else if (ev.key === 'ArrowLeft' || ev.key === 'ArrowUp') next = (idx - 1 + list.length) % list.length;
        else if (ev.key === 'Home') next = 0;
        else if (ev.key === 'End') next = list.length - 1;
        else if (ev.key === 'Enter' || ev.key === ' ') { ev.preventDefault(); openTile(tile); return; }
        else return;
        ev.preventDefault();
        focusTile(next, true);
      });
      host.addEventListener('focusin', function (ev) {
        var tile = ev.target && ev.target.closest ? ev.target.closest('[data-home-tile]') : null;
        if (!tile) return;
        var list = Array.prototype.slice.call(host.querySelectorAll('[data-home-tile]'));
        var idx = list.indexOf(tile);
        if (idx >= 0) focusTile(idx, false);
      });
    }
    return host;
  }

  function tiles() {
    var box = el('home-tiles');
    return box ? Array.prototype.slice.call(box.querySelectorAll('[data-home-tile]')) : [];
  }

  function focusTile(index, moveFocus) {
    var list = tiles();
    if (!list.length) return;
    var idx = (index + list.length) % list.length;
    S.activeTile = idx;
    for (var i = 0; i < list.length; i++) list[i].setAttribute('tabindex', i === idx ? '0' : '-1');
    if (moveFocus) { try { list[idx].focus({ preventScroll: true }); } catch (_) { try { list[idx].focus(); } catch (__) { /* ignore */ } } }
    emit('tile-focus', { tile: list[idx].dataset.homeTile });
    playHook('focus', 'focus');
  }

  function markActiveTile(tileId) {
    var list = tiles();
    for (var i = 0; i < list.length; i++) {
      var on = list[i].dataset.homeTile === tileId;
      list[i].classList.toggle('is-active', on);
      if (on) list[i].setAttribute('aria-current', 'page'); else list[i].removeAttribute('aria-current');
    }
  }

  function openTile(tile) {
    if (!tile) return;
    var id = tile.dataset.homeTile || '';
    var def = null;
    for (var i = 0; i < TILE_DEFS.length; i++) if (TILE_DEFS[i].id === id) def = TILE_DEFS[i];
    if (!def) return;
    S.currentTile = id;
    markActiveTile(id);
    var list = tiles();
    var idx = list.indexOf(tile);
    if (idx >= 0) focusTile(idx, false);
    emit('tile-open', { tile: id, screen: def.screen });
    playHook('confirm', 'confirm');
    var a = app();
    var st = appState();
    if (def.sysTab && st) st.sysTab = def.sysTab;
    if (a && typeof a.go === 'function') a.go(def.screen);
    else if (window.DSMApp && DSMApp.go) DSMApp.go(def.screen);
  }

  function nowPlayingInfo() {
    var st = appState() || {};
    var audio = st.audio || {};
    var music = st.music || {};
    var ap = audio.playback || {};
    var mp = music.playback || {};
    if (ap.state === 'playing' || ap.state === 'paused') {
      var name = audio.source && audio.source.name ? audio.source.name : t('Аудио', 'Audio');
      return { active: true, title: name, sub: (ap.state === 'playing' ? t('Играет', 'Playing') : t('Пауза', 'Paused')) + ' · ' + Number(ap.position_seconds || 0).toFixed(1) + ' / ' + Number(ap.duration_seconds || 0).toFixed(1) + ' ' + t('с', 's') };
    }
    if (mp.state === 'playing' || mp.state === 'paused') {
      var label = mp.label || (music.adaptive && music.adaptive.style) || (music.layer && music.layer.style) || 'MusicDirector';
      return { active: true, title: String(label), sub: (mp.state === 'playing' ? t('Играет', 'Playing') : t('Пауза', 'Paused')) + ' · ' + String(mp.target || '') };
    }
    return { active: false, title: t('Тишина', 'Silence'), sub: t('Ничего не играет', 'Nothing is playing') };
  }

  function updateHomeDom() {
    if (!el('ps-home')) return;
    var st = appState();
    if (!st) return;
    var display = st.display || {};
    var cfgApp = (st.config && st.config.app) || {};
    var now = new Date();
    var hh = String(now.getHours()).padStart(2, '0') + ':' + String(now.getMinutes()).padStart(2, '0');
    var clockEl = el('ps-clock'), dateEl = el('ps-date');
    if (clockEl) clockEl.textContent = hh;
    if (dateEl) {
      try {
        dateEl.textContent = now.toLocaleDateString(isEn() ? 'en-US' : 'ru-RU', { weekday: 'short', day: 'numeric', month: 'long' });
      } catch (_) { dateEl.textContent = now.toDateString(); }
    }
    var greet = el('home-hero') ? el('home-hero').querySelector('[data-ps="greet"]') : null;
    if (greet) {
      var h = now.getHours();
      greet.textContent = h < 5 ? t('Доброй ночи', 'Good night') : h < 12 ? t('Доброе утро', 'Good morning') : h < 18 ? t('Добрый день', 'Good afternoon') : t('Добрый вечер', 'Good evening');
    }
    var connected = display.connected === undefined ? null : !!display.connected;
    var connText = connected === true ? t('Подключён', 'Connected') : (connected === false ? t('Нет геймпада', 'No gamepad') : '—');
    var battText = '—';
    var hdrBatt = el('hdr-batt-text');
    if (hdrBatt && hdrBatt.textContent && hdrBatt.textContent.trim() && hdrBatt.textContent.trim() !== '—') battText = hdrBatt.textContent.trim();
    var chipConn = el('ps-chip-conn'), chipBatt = el('ps-chip-batt');
    if (chipConn) chipConn.textContent = connText;
    if (chipBatt) chipBatt.textContent = t('Заряд ', 'Battery ') + battText;
    var nowInfo = nowPlayingInfo();
    var nowTitle = el('home-hero') ? el('home-hero').querySelector('[data-ps="now-title"]') : null;
    var nowSub = el('home-hero') ? el('home-hero').querySelector('[data-ps="now-sub"]') : null;
    if (nowTitle) nowTitle.textContent = nowInfo.title;
    if (nowSub) nowSub.textContent = nowInfo.sub;
    var hero = el('home-hero');
    if (hero) hero.classList.toggle('is-playing', nowInfo.active);
    var profileName = display.active_profile_name || display.active_profile || '—';
    var skin = cfgApp.ui_skin && cfgApp.ui_skin !== 'default' ? cfgApp.ui_skin : t('Стандартная тема', 'Default theme');
    var subs = {
      gamepad: connText + (battText !== '—' ? ' · ' + battText : ''),
      audio: nowInfo.active ? nowInfo.title : nowInfo.title,
      electronika: t('4 игры · Song Engine', '4 games · Song Engine'),
      profiles: profileName,
      look: skin,
      system: (st.version ? 'v' + st.version : t('Настройки', 'Settings'))
    };
    for (var id in subs) {
      var se = document.querySelector('[data-ps-tile-sub="' + id + '"]');
      if (se) se.textContent = subs[id];
    }
    var widgets = {
      conn: connText,
      'conn-sub': battText !== '—' ? t('Заряд ', 'Battery ') + battText : t('Подключите геймпад', 'Connect a gamepad'),
      now: nowInfo.title,
      'now-sub': nowInfo.sub,
      profile: profileName,
      'profile-sub': t('Активный профиль', 'Active profile')
    };
    for (var wid in widgets) {
      var we = document.querySelector('[data-ps-w="' + wid + '"]');
      if (we) we.textContent = widgets[wid];
    }
    var nowSig = nowInfo.active + '|' + nowInfo.title;
    if (S.lastNowSig && S.lastNowSig !== nowSig) emit('song-change', { title: nowInfo.title, active: nowInfo.active });
    S.lastNowSig = nowSig;
    var perfMeta = el('ps-visualizer-meta');
    if (perfMeta) perfMeta.textContent = 'L' + S.perfLevel + ' · ' + S.frameAvg.toFixed(1) + ' ms · ' + S.visFrames + 'f';
    var list = tiles();
    if (list.length) {
      for (var i = 0; i < list.length; i++) {
        var tid = list[i].dataset.homeTile;
        var def = null;
        for (var k = 0; k < TILE_DEFS.length; k++) if (TILE_DEFS[k].id === tid) def = TILE_DEFS[k];
        if (def) list[i].setAttribute('aria-label', (isEn() ? def.en : def.ru) + ': ' + (subs[tid] || ''));
      }
    }
  }

  function onScreenChange(screen, opts) {
    if (S.variant !== 'playstation') return;
    var st = appState();
    if (!st) return;
    var sc = screen || st.screen || '';
    S.screen = sc;
    if (sc === 'simple') {
      S.currentTile = '';
      markActiveTile('');
      if (S.phase === 'ready' || S.phase === 'resuming') { startTick(); startLoop(); }
    } else {
      stopLoop();
      stopTick();
    }
    if (sc === 'simple') {
      // handled above
    } else {
      var found = '';
      if (!S.currentTile) {
        for (var i = 0; i < TILE_DEFS.length; i++) {
          var d = TILE_DEFS[i];
          if (d.screen === sc && (!d.sysTab || (st.sysTab || '') === d.sysTab)) { found = d.id; break; }
        }
      } else {
        for (var j = 0; j < TILE_DEFS.length; j++) if (TILE_DEFS[j].id === S.currentTile && TILE_DEFS[j].screen === sc) found = S.currentTile;
        if (!found) {
          for (var k = 0; k < TILE_DEFS.length; k++) {
            var dd = TILE_DEFS[k];
            if (dd.screen === sc && !dd.sysTab) { found = dd.id; break; }
          }
        }
      }
      if (found) { S.currentTile = found; markActiveTile(found); }
    }
    if (S.variant === 'playstation' && !reducedMotion()) {
      var host = document.querySelector('.screen.is-active');
      if (host) {
        host.classList.remove('ps-screen-in');
        void host.offsetWidth;
        host.classList.add('ps-screen-in');
        setTimeout(function () { try { host.classList.remove('ps-screen-in'); } catch (_) {} }, 420);
      }
      emit('screen-change', { screen: sc });
    }
    updateHomeDom();
  }

  function onSimpleRendered() {
    if (S.variant !== 'playstation') return;
    var host = el('ps-home');
    if (!host) return;
    var lang = isEn() ? 'en' : 'ru';
    if (S.lastLang !== lang) {
      // Language switched: rebuild static labels once.
      host.dataset.built = '';
      S.lastLang = lang;
    }
    host = buildHome();
    if (!host) return;
    host.hidden = false;
    S.screen = 'simple';
    if (S.phase === 'ready' || S.phase === 'resuming') { startTick(); startLoop(); }
    updateHomeDom();
  }

  function onLangChange() {
    if (S.variant !== 'playstation') return;
    S.lastLang = '';
    var host = el('ps-home');
    if (host) { host.dataset.built = ''; buildHome(); }
    if (S.splashLabel) S.splashLabel.textContent = t('Активация оформления…', 'Activating appearance…');
    var skipBtn = el('shell-boot-skip');
    if (skipBtn) skipBtn.textContent = t('Пропустить', 'Skip');
    var sub = el('shell-boot-sub');
    if (sub) sub.textContent = t('Загрузка сцены…', 'Loading scene…');
    if (S.overlay) S.overlay.setAttribute('aria-label', t('Запуск оболочки', 'Shell startup'));
    updateHomeDom();
  }

  /* ---------------------------------------------------------------------- *
   *  Visualizer + FPS governor (single rAF)
   * ---------------------------------------------------------------------- */

  function basePerfLevel() {
    try {
      var hc = navigator.hardwareConcurrency || 8;
      var save = !!(navigator.connection && navigator.connection.saveData);
      return (hc <= 2 || save) ? 1 : 0;
    } catch (_) { return 0; }
  }

  function resetGovernor() {
    S.minPerfLevel = basePerfLevel();
    S.perfLevel = S.minPerfLevel;
    S.frameSamples = [];
    S.frameAvg = 16.7;
    S.slowStreak = 0;
    S.lastUpgradeTs = 0;
    S.govClock = 0;
    if (document.body) {
      if (S.variant === 'playstation') document.body.setAttribute('data-perf-level', 'L' + S.perfLevel);
    }
    if (window.SkinRenderer && typeof window.SkinRenderer.setLod === 'function') {
      try { window.SkinRenderer.setLod(S.variant === 'playstation' ? S.perfLevel : 0); } catch (_) { /* ignore */ }
    }
  }

  function setPerfLevel(level) {
    var next = clamp(Math.round(level), 0, 3);
    if (next === S.perfLevel) return;
    S.perfLevel = next;
    S.frameSamples = [];
    S.slowStreak = 0;
    if (document.body) document.body.setAttribute('data-perf-level', 'L' + next);
    if (window.SkinRenderer && typeof window.SkinRenderer.setLod === 'function') {
      try { window.SkinRenderer.setLod(next); } catch (_) { /* ignore */ }
    }
    S.staticDrawn = false;
  }

  function feedGovernor(dt, now) {
    if (!isFinite(dt) || dt <= 0) return;
    if (dt > 500) dt = 500;
    S.frameSamples.push(dt);
    if (S.frameSamples.length > 60) S.frameSamples.shift();
    if (dt > 50) S.slowStreak++; else S.slowStreak = 0;
    var sum = 0;
    for (var i = 0; i < S.frameSamples.length; i++) sum += S.frameSamples[i];
    S.frameAvg = sum / S.frameSamples.length;
    var target = S.perfLevel;
    if (S.slowStreak >= 3 || S.frameAvg > 40) target = 3;
    else if (S.frameAvg > 28) target = Math.max(S.perfLevel, 2);
    else if (S.frameAvg > 22) target = Math.max(S.perfLevel, 1);
    if (target > S.perfLevel) {
      setPerfLevel(target);
      S.lastUpgradeTs = now;
      return;
    }
    // Upgrade back only after 10 s without pressure and avg < 15 ms.
    if (S.frameSamples.length >= 30 && S.frameAvg < 15 && S.perfLevel > S.minPerfLevel) {
      if (!S.lastUpgradeTs || now - S.lastUpgradeTs >= 10000) {
        setPerfLevel(S.perfLevel - 1);
        S.lastUpgradeTs = now;
      }
    }
  }

  function visDpr() {
    var dpr = Math.min(2, window.devicePixelRatio || 1);
    if (window.innerWidth * window.innerHeight > 2000000) dpr = Math.min(1.5, dpr);
    if (S.perfLevel >= 2) dpr = 1;
    return dpr;
  }

  function cssVar(name, fallback) {
    try {
      var v = getComputedStyle(document.documentElement).getPropertyValue(name).trim();
      return v || fallback;
    } catch (_) { return fallback; }
  }

  function drawBars(ts, once) {
    var cv = S.visCanvas, ctx = S.visCtx;
    if (!cv || !ctx) return;
    var cw = Math.max(120, Math.round(cv.clientWidth || 320));
    var ch = Math.max(32, Math.round(cv.clientHeight || 56));
    var dpr = visDpr();
    var ew = Math.round(cw * dpr), eh = Math.round(ch * dpr);
    if (cv.width !== ew || cv.height !== eh) {
      cv.width = ew; cv.height = eh;
      S.visW = cw; S.visH = ch;
    }
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, cw, ch);
    var accent = cssVar('--skin-accent', '#ff7eb6');
    var accent2 = cssVar('--skin-accent2', '#5ce1e6');
    var now = nowPlayingInfo();
    var bars = S.perfLevel >= 2 ? 12 : (S.perfLevel === 1 ? 18 : 26);
    var gap = 2;
    var bw = Math.max(2, (cw - gap * (bars - 1)) / bars);
    var tsec = once ? 0 : ts * 0.001;
    var energy = now.active ? 1.0 : 0.42;
    for (var i = 0; i < bars; i++) {
      var u = i / Math.max(1, bars - 1);
      var wave = 0.5 + 0.5 * Math.sin(tsec * (1.6 + u * 2.2) + i * 0.73);
      var pulse = 0.5 + 0.5 * Math.sin(tsec * 0.7 + i * 0.31);
      var h = clamp((0.12 + 0.88 * (wave * 0.65 + pulse * 0.35) * energy), 0.08, 1.0) * (ch - 6);
      ctx.globalAlpha = 0.55 + 0.4 * wave;
      ctx.fillStyle = i % 3 === 0 ? accent2 : accent;
      var x = i * (bw + gap);
      var y = ch - 2 - h;
      ctx.fillRect(x, y, bw, h);
    }
    ctx.globalAlpha = 1;
  }

  function drawVisualizer(ts) {
    if (S.variant !== 'playstation') return;
    if (reducedMotion() || S.perfLevel >= 3) {
      if (!S.staticDrawn) { drawBars(0, true); S.staticDrawn = true; }
      return;
    }
    drawBars(ts, false);
    S.visFrames++;
  }

  function frameTick(ts) {
    S.raf = 0;
    if (S.variant !== 'playstation' || S.screen !== 'simple') return;
    S.raf = window.requestAnimationFrame(frameTick);
    if (document.visibilityState !== 'visible') return;
    if (S.phase === 'suspending' || S.phase === 'suspended' || S.phase === 'powering-off' || S.phase === 'booting' || S.phase === 'splash') return;
    var dt = S.lastFrameTs ? (ts - S.lastFrameTs) : 16.7;
    S.lastFrameTs = ts;
    if (dt > 0 && dt < 500) feedGovernor(dt, ts);
    drawVisualizer(ts);
  }

  function startLoop() {
    if (S.raf) return;
    if (S.variant !== 'playstation' || S.screen !== 'simple') return;
    S.lastFrameTs = 0;
    S.raf = window.requestAnimationFrame(frameTick);
  }
  function stopLoop() {
    if (S.raf) { try { window.cancelAnimationFrame(S.raf); } catch (_) {} S.raf = 0; }
    S.lastFrameTs = 0;
  }

  function tick() {
    if (S.variant !== 'playstation') return;
    updateHomeDom();
  }
  function startTick() {
    if (S.tickTimer) return;
    S.tickTimer = setInterval(tick, 1000);
  }
  function stopTick() {
    if (S.tickTimer) { clearInterval(S.tickTimer); S.tickTimer = 0; }
  }

  /* ---------------------------------------------------------------------- *
   *  Variant lifecycle (called by app.js bridge)
   * ---------------------------------------------------------------------- */

  function setVariant(v) {
    var next = v === 'playstation' ? 'playstation' : 'classic';
    var prev = S.variant;
    S.variant = next;
    if (next === 'playstation') {
      ensureOverlays();
      var host = buildHome();
      if (host) host.hidden = false;
      if (document.body) document.body.setAttribute('data-shell-ready', '1');
      if (prev !== 'playstation') {
        resetGovernor();
        if (document.body) document.body.setAttribute('data-perf-level', 'L' + S.perfLevel);
        S.lastLang = isEn() ? 'en' : 'ru';
        if (S.phase === 'classic' || S.phase === 'ready' || !S.phase) setPhase('ready');
        if (host) {
          S.screen = 'simple';
          updateHomeDom();
          startTick();
          startLoop();
        }
      }
    } else {
      clearBootTimers();
      if (S.suspendTimer) { clearTimeout(S.suspendTimer); S.suspendTimer = 0; }
      if (S.resumeTimer) { clearTimeout(S.resumeTimer); S.resumeTimer = 0; }
      hideOverlays();
      stopLoop();
      stopTick();
      var h = el('ps-home');
      if (h) { h.hidden = true; h.innerHTML = ''; h.dataset.built = ''; }
      S.visCanvas = null;
      S.visCtx = null;
      if (document.body) {
        document.body.removeAttribute('data-perf-level');
        document.body.removeAttribute('data-shell-phase');
        document.body.removeAttribute('data-shell-ready');
      }
      if (window.SkinRenderer && typeof window.SkinRenderer.setLod === 'function') {
        try { window.SkinRenderer.setLod(0); } catch (_) { /* ignore */ }
      }
      S.phase = 'classic';
      S.bootedOnce = false;
      S.currentTile = '';
      S.screen = '';
    }
  }

  function onVariantSwitch(next) {
    var v = next === 'playstation' ? 'playstation' : 'classic';
    if (v === 'playstation') {
      var a = app();
      if (a && typeof a.go === 'function') {
        try { a.go('simple', { keepScroll: true }); } catch (_) {}
      }
      if (S.bootedOnce && !reducedMotion()) startVariantTransition();
      else { setPhase('ready'); S.staticDrawn = false; }
    } else {
      var a2 = app();
      if (a2 && typeof a2.ensureAllowed === 'function') { try { a2.ensureAllowed(); } catch (_) {} }
    }
  }

  function onBootReady(data, opts) {
    opts = opts || {};
    if (S.variant !== 'playstation') return;
    S.bootedOnce = true;
    if (opts.onboardingCover) { setPhase('ready'); return; }
    startBootScenario({});
  }

  function onA11yChange() {
    if (S.variant !== 'playstation') return;
    S.staticDrawn = false;
    if (reducedMotion() && S.visCtx) drawBars(0, true);
  }

  function onVisibility() {
    if (S.variant !== 'playstation') return;
    if (document.visibilityState === 'hidden') sleep();
    else wake();
  }

  /* ---------------------------------------------------------------------- *
   *  Global wiring + tests API
   * ---------------------------------------------------------------------- */

  function wire() {
    document.addEventListener('keydown', function (ev) {
      if (S.variant !== 'playstation') return;
      if (S.phase === 'booting' || S.phase === 'splash' || S.phase === 'powering-off') {
        if (ev.key === 'Escape' || ev.key === 'Enter' || ev.key === ' ') { ev.preventDefault(); skipBoot(); }
        return;
      }
      if (ev.key === 'Escape' && el('home-tiles') && document.activeElement && document.activeElement.closest && document.activeElement.closest('#home-tiles')) {
        var a = app();
        if (a && a.go) { ev.preventDefault(); a.go('simple', { keepScroll: true }); }
      }
    }, true);
    document.addEventListener('visibilitychange', onVisibility);
    window.addEventListener('pagehide', function () {
      if (S.variant === 'playstation') {
        stopLoop();
        stopTick();
      }
    });
    window.addEventListener('resize', function () {
      if (S.variant === 'playstation') S.staticDrawn = false;
    });
  }

  window.PSShell = {
    emit: emit,
    setVariant: setVariant,
    onVariantSwitch: onVariantSwitch,
    onBootReady: onBootReady,
    onScreenChange: onScreenChange,
    onSimpleRendered: onSimpleRendered,
    onLangChange: onLangChange,
    onA11yChange: onA11yChange,
    replayBoot: function (opts) { return startBootScenario(opts || {}); },
    skipBoot: skipBoot,
    sleep: sleep,
    wake: wake,
    __test: {
      state: function () {
        return {
          variant: S.variant,
          phase: S.phase,
          bootSkipped: S.bootSkipped,
          bootCount: S.bootCount,
          splashCount: S.splashCount,
          skipCount: S.skipCount,
          suspendCount: S.suspendCount,
          resumeCount: S.resumeCount,
          tileCount: tiles().length,
          activeTile: S.activeTile,
          currentTile: S.currentTile,
          perfLevel: S.perfLevel,
          perfName: 'L' + S.perfLevel,
          minPerfLevel: S.minPerfLevel,
          frameAvg: S.frameAvg,
          visFrames: S.visFrames,
          preset: S.lastPreset,
          splashPreset: S.lastSplashPreset,
          bootDurationMs: S.bootDurationMs,
          splashDurationMs: S.splashDurationMs,
          reducedMotion: reducedMotion(),
          hasOverlays: !!S.overlay,
          bootVisible: !!(S.overlay && !S.overlay.hidden),
          splashVisible: !!(S.splashEl && !S.splashEl.hidden),
          bootArtPreset: el('shell-boot-art') ? el('shell-boot-art').getAttribute('data-boot-preset') : null,
          splashArtPreset: el('shell-splash-art') ? el('shell-splash-art').getAttribute('data-splash-preset') : null,
          hasHero: !!el('home-hero'),
          hasTiles: !!el('home-tiles'),
          hasVisualizer: !!S.visCanvas,
          visualizerFrames: S.visFrames,
          homeHidden: el('ps-home') ? !!el('ps-home').hidden : null
        };
      },
      simulateFrames: function (dt, count, stepMs) {
        var n = Math.max(1, Math.min(600, Math.round(Number(count) || 1)));
        var step = Number(stepMs) || 0;
        for (var i = 0; i < n; i++) {
          S.govClock += (Number(dt) || 16.7) + step;
          feedGovernor(Number(dt) || 16.7, S.govClock);
        }
        return { perfLevel: S.perfLevel, frameAvg: S.frameAvg };
      },
      resetGovernor: function () { resetGovernor(); return S.perfLevel; }
    }
  };

  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', wire);
  else wire();
})();
