/* ==========================================================================
   0.2.12 — animated UI skins runtime (trusted renderer).
   Skins are declarative manifests + inert assets served by the host after
   validation; no code from a skin is ever evaluated. The Audio Engine renders
   the skin soundscape through /api/skins/audio.
   ========================================================================== */
(function () {
  'use strict';

  var TOKEN_KEY = 'dsm_token';
  var reducedMq = window.matchMedia ? window.matchMedia('(prefers-reduced-motion: reduce)') : null;
  var state = {
    catalog: null,
    activeId: 'default',
    manifest: null,
    manifestKey: '',
    assets: {},
    objectUrls: [],
    layers: {},
    stage: null,
    particles: null,
    particlesCtx: null,
    particlesList: [],
    bursts: [],
    raf: 0,
    pollTimer: 0,
    pollBusy: false,
    prevPressed: {},
    lastSound: {},
    lastTiltSound: 0,
    soundOn: true,
    splashPlayed: false,
    message: '',
    mountTimer: 0,
    error: '',
    liveCount: 0,
    previewKind: 'splash',
    tiltX: 0,
    tiltY: 0,
    lastReaction: {},
    prevBatteryState: '',
    prevConnected: null,
    prevBattFull: false,
    rightStickActive: false,
    userGestured: false,
    sceneMounted: false,
    rendererError: '',
    visBusy: false,
    visLast: 0,
    visEnergy: { low: 0.26, mid: 0.26, high: 0.26, energy: 0.26 }
  };

  function token() {
    try { return sessionStorage.getItem(TOKEN_KEY) || ''; } catch (_) { return ''; }
  }
  function isEn() {
    try { return !!(window.DSM_I18N && typeof window.DSM_I18N.getLang === 'function' && window.DSM_I18N.getLang() === 'en'); } catch (_) { return false; }
  }
  function t(ru, en) { return isEn() ? en : ru; }
  function esc(s) {
    return String(s == null ? '' : s).replace(/[&<>"']/g, function (c) {
      return ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c];
    });
  }
  function clamp(v, a, b) { return v < a ? a : (v > b ? b : v); }
  function reducedMotion() { return !!(reducedMq && reducedMq.matches); }

  async function api(path, opts) {
    opts = opts || {};
    var headers = { 'X-DSM-Token': token() };
    var init = { method: opts.method || 'GET', headers: headers, cache: 'no-store', credentials: 'omit' };
    if (opts.raw !== undefined) {
      init.body = opts.raw;
      if (opts.contentType) headers['Content-Type'] = opts.contentType;
    } else if (opts.body !== undefined) {
      headers['Content-Type'] = 'application/json';
      init.body = JSON.stringify(opts.body);
      if (opts.contentType) headers['Content-Type'] = opts.contentType;
    }
    var res = await fetch(path, init);
    var data = null;
    try { data = await res.json(); } catch (_) { data = null; }
    if (!res.ok) throw new Error((data && data.error) || ('HTTP ' + res.status));
    if (data && data.ok === false) throw new Error(data.error || t('Операция не выполнена', 'Operation failed'));
    return data;
  }

  /* ---------------------------------------------------------------------- *
   *  Stage and layer renderer
   * ---------------------------------------------------------------------- */

  function ensureStage() {
    if (state.stage && document.body.contains(state.stage)) return state.stage;
    var stage = document.getElementById('skin-stage');
    if (!stage) {
      stage = document.createElement('div');
      stage.id = 'skin-stage';
      stage.className = 'skin-stage';
      stage.setAttribute('aria-hidden', 'true');
      var app = document.getElementById('app');
      if (app && app.parentNode) app.parentNode.insertBefore(stage, app);
      else document.body.insertBefore(stage, document.body.firstChild);
    }
    state.stage = stage;
    return stage;
  }

  function revokeAssets() {
    for (var i = 0; i < state.objectUrls.length; i++) {
      try { URL.revokeObjectURL(state.objectUrls[i]); } catch (_) { /* ignore */ }
    }
    state.objectUrls = [];
    state.assets = {};
  }

  function teardownStage() {
    stopParticles();
    stopPoll();
    if (window.SkinRenderer && typeof window.SkinRenderer.destroy === 'function') {
      try { window.SkinRenderer.destroy(); } catch (_) { /* ignore */ }
    }
    state.sceneMounted = false;
    state.rendererError = '';
    revokeAssets();
    if (state.stage) state.stage.innerHTML = '';
    state.layers = {};
    state.manifest = null;
    state.manifestKey = '';
    state.particles = null;
    state.particlesCtx = null;
    state.particlesList = [];
    state.bursts = [];
    state.tiltX = 0; state.tiltY = 0;
    var b = document.body;
    if (b) {
      b.classList.remove('has-skin', 'skin-color-flash');
      b.removeAttribute('data-skin');
    }
    var root = document.documentElement;
    if (root) {
      ['--skin-bg','--skin-bg2','--skin-surface','--skin-accent','--skin-accent2','--skin-text','--skin-muted','--skin-glow',
       '--skin-accent-ink','--sk-radius-card','--sk-radius-control','--sk-radius-tile','--sk-density',
       '--sk-glass-blur','--sk-glass-alpha','--sk-glass-saturate','--sk-shadow','--sk-focus-style','--sk-focus-width',
       '--sk-focus-offset','--sk-cursor-fx','--sk-cursor-radius','--sk-cursor-opacity','--sk-motion-speed',
       '--sk-motion-easing','--sk-tilt-x','--sk-tilt-y'].forEach(function (k) {
        root.style.removeProperty(k);
      });
    }
    if (b) {
      ['data-motion','data-motion-screen','data-motion-tile','data-motion-press','data-density','data-cursor-fx',
       'data-shell-layout','data-shell-hero','data-source-schema'].forEach(function (a) { b.removeAttribute(a); });
    }
    state.lastReaction = {};
    state.prevBattFull = false;
    state.prevBatteryState = '';
    state.prevConnected = null;
    state.rightStickActive = false;
    try { document.dispatchEvent(new CustomEvent('dsm:skin-change')); } catch (_) { /* ignore */ }
  }

  function applyPalette(m) {
    var p = m.palette || {};
    var root = document.documentElement;
    root.style.setProperty('--skin-bg', safeHex(p.bg, '#1B0F2E'));
    root.style.setProperty('--skin-bg2', safeHex(p.bg2, '#3A1450'));
    root.style.setProperty('--skin-surface', safeHex(p.surface, '#2A1745'));
    root.style.setProperty('--skin-accent', safeHex(p.accent, '#FF7EB6'));
    root.style.setProperty('--skin-accent2', safeHex(p.accent2, '#5CE1E6'));
    root.style.setProperty('--skin-text', safeHex(p.text, '#FFF1E0'));
    root.style.setProperty('--skin-muted', safeHex(p.muted, '#F4C7DE'));
    root.style.setProperty('--skin-glow', safeHex(p.glow, '#FF9E7A'));
    document.body.classList.add('has-skin');
    document.body.setAttribute('data-skin', String(m.id || '').replace(/[^a-z0-9_-]/gi, ''));
    try { document.dispatchEvent(new CustomEvent('dsm:skin-change')); } catch (_) { /* ignore */ }
  }

  function safeEnum(v, list, fallback) {
    var s = String(v == null ? '' : v);
    return list.indexOf(s) >= 0 ? s : fallback;
  }
  function safeNum(v, lo, hi, fallback) {
    var n = Number(v);
    if (!isFinite(n)) n = fallback;
    return clamp(n, lo, hi);
  }
  function safeHex(v, fallback) {
    var s = String(v == null ? '' : v);
    return /^#[0-9a-fA-F]{6}$/.test(s) ? s : fallback;
  }
  function motionOf(m) {
    return (m && m.motion && typeof m.motion === 'object') ? m.motion : {};
  }
  function applyMotion(m) {
    var root = document.documentElement, body = document.body;
    if (!root || !body) return;
    var mo = motionOf(m);
    var pack = reducedMotion() ? 'none' : safeEnum(mo.pack, ['calm', 'snappy', 'fluid', 'cinematic', 'retro', 'none'], 'calm');
    body.setAttribute('data-motion', pack);
    body.setAttribute('data-motion-screen', safeEnum(mo.screen_in, ['fade', 'slide', 'zoom-soft', 'blur'], 'fade'));
    body.setAttribute('data-motion-tile', safeEnum(mo.tile_focus, ['lift', 'lift-glow', 'scale', 'glow'], 'lift'));
    body.setAttribute('data-motion-press', safeEnum(mo.press, ['none', 'ripple', 'scale', 'dim'], 'none'));
    root.style.setProperty('--sk-motion-speed', String(safeNum(mo.speed, 0.5, 2.0, 1.0)));
    root.style.setProperty('--sk-motion-easing', safeEnum(mo.easing, ['standard', 'linear', 'spring', 'decelerate', 'accelerate'], 'standard'));
  }
  function applyTokens(m) {
    var root = document.documentElement, body = document.body;
    if (!root || !body) return;
    var tk = (m && m.tokens && typeof m.tokens === 'object') ? m.tokens : {};
    var rad = (tk.radius && typeof tk.radius === 'object') ? tk.radius : {};
    root.style.setProperty('--sk-radius-card', Math.round(safeNum(rad.card, 0, 32, 22)) + 'px');
    root.style.setProperty('--sk-radius-control', Math.round(safeNum(rad.control, 0, 32, 14)) + 'px');
    root.style.setProperty('--sk-radius-tile', Math.round(safeNum(rad.tile, 0, 32, 20)) + 'px');
    var density = safeEnum(tk.density, ['comfortable', 'compact'], 'comfortable');
    root.style.setProperty('--sk-density', density);
    body.setAttribute('data-density', density);
    var glass = (tk.glass && typeof tk.glass === 'object') ? tk.glass : {};
    root.style.setProperty('--sk-glass-blur', safeNum(glass.blur, 0, 18, 0).toFixed(1) + 'px');
    root.style.setProperty('--sk-glass-alpha', safeNum(glass.alpha, 0.5, 1.0, 1.0).toFixed(3));
    root.style.setProperty('--sk-glass-saturate', safeNum(glass.saturate, 0.8, 1.4, 1.0).toFixed(3));
    root.style.setProperty('--sk-shadow', safeEnum(tk.shadow, ['flat', 'soft', 'raised', 'glow'], 'flat'));
    root.style.setProperty('--skin-accent-ink', safeHex(tk.accent_ink, '#0B0E14'));
    var focus = (tk.focus && typeof tk.focus === 'object') ? tk.focus : {};
    root.style.setProperty('--sk-focus-style', safeEnum(focus.style, ['ring', 'ring-glow', 'bar'], 'ring'));
    root.style.setProperty('--sk-focus-width', Math.round(safeNum(focus.width, 2, 4, 2)) + 'px');
    root.style.setProperty('--sk-focus-offset', Math.round(safeNum(focus.offset, 0, 6, 2)) + 'px');
    var cursor = (tk.cursor && typeof tk.cursor === 'object') ? tk.cursor : {};
    var cfx = safeEnum(cursor.fx, ['none', 'spotlight', 'ring', 'trail'], 'none');
    root.style.setProperty('--sk-cursor-fx', cfx);
    root.style.setProperty('--sk-cursor-radius', Math.round(safeNum(cursor.radius, cfx === 'none' ? 0 : 40, 240, 0)) + 'px');
    root.style.setProperty('--sk-cursor-opacity', safeNum(cursor.opacity, 0, 0.35, 0).toFixed(3));
    body.setAttribute('data-cursor-fx', cfx);
    var shell = (m && m.shell && typeof m.shell === 'object') ? m.shell : {};
    var home = (shell.home && typeof shell.home === 'object') ? shell.home : {};
    body.setAttribute('data-shell-layout', safeEnum(home.layout, ['classic', 'tiles'], 'classic'));
    body.setAttribute('data-shell-hero', safeEnum(home.hero, ['gamepad', 'now-playing', 'clock', 'none'], 'gamepad'));
    body.setAttribute('data-source-schema', String(m && Number(m.source_schema) === 2 ? 2 : 1));
    applyMotion(m);
  }
  function phaseLogoAssets(m) {
    var out = [];
    var shell = (m && m.shell && typeof m.shell === 'object') ? m.shell : {};
    ['boot', 'splash', 'suspend', 'resume'].forEach(function (phase) {
      var p = shell[phase];
      if (p && typeof p === 'object' && p.logo_asset) out.push(String(p.logo_asset));
    });
    return out;
  }

  async function loadAssets(m) {
    var urls = {};
    var assets = [];
    var layers = Array.isArray(m.layers) ? m.layers : [];
    for (var i = 0; i < layers.length; i++) {
      if (layers[i].asset) assets.push(layers[i].asset);
    }
    phaseLogoAssets(m).forEach(function (a) { assets.push(a); });
    if (m.scene && Array.isArray(m.scene.nodes)) {
      for (var sn = 0; sn < m.scene.nodes.length; sn++) {
        if (m.scene.nodes[sn] && m.scene.nodes[sn].asset) assets.push(m.scene.nodes[sn].asset);
      }
    }
    for (var j = 0; j < assets.length; j++) {
      var asset = assets[j];
      if (!asset || urls[asset]) continue;
      try {
        var res = await fetch('/api/skins/asset/' + encodeURIComponent(m.id) + '/' + encodeURIComponent(asset), {
          headers: { 'X-DSM-Token': token() }, cache: 'no-store', credentials: 'omit'
        });
        if (!res.ok) continue;
        var blob = await res.blob();
        var url = URL.createObjectURL(blob);
        urls[asset] = url;
        state.objectUrls.push(url);
      } catch (_) { /* skip missing asset */ }
    }
    state.assets = urls;
  }

  function renderStage(m) {
    var stage = ensureStage();
    if (window.SkinRenderer && typeof window.SkinRenderer.destroy === 'function') {
      try { window.SkinRenderer.destroy(); } catch (_) { /* ignore */ }
    }
    state.sceneMounted = false;
    state.rendererError = '';
    stage.innerHTML = '';
    var layers = Array.isArray(m.layers) ? m.layers : [];
    for (var i = 0; i < layers.length; i++) {
      var l = layers[i];
      var p = (l.params && typeof l.params === 'object') ? l.params : {};
      var el = document.createElement('div');
      el.className = 'skin-layer skin-kind-' + l.kind;
      el.setAttribute('data-layer', l.id);
      if (l.blend) el.setAttribute('data-blend', l.blend);
      el.style.setProperty('--sk-op', String(l.opacity == null ? 1 : l.opacity));
      el.style.setProperty('--sk-depth', String(l.depth == null ? 0.5 : l.depth));
      el.style.setProperty('--sk-speed', String(l.speed == null ? 0.5 : l.speed));
      el.style.zIndex = String(i + 1);
      if (l.color_a) el.style.setProperty('--sk-a', l.color_a);
      if (l.color_b) el.style.setProperty('--sk-b', l.color_b);
      if (l.color_c) el.style.setProperty('--sk-c', l.color_c);
      if (l.kind === 'clouds') {
        for (var c = 0; c < 4; c++) {
          var cl = document.createElement('span');
          cl.className = 'skin-cloud';
          el.appendChild(cl);
        }
      } else if (l.kind === 'particles') {
        var cv = document.createElement('canvas');
        cv.className = 'skin-particles-canvas';
        el.appendChild(cv);
        state.particles = cv;
        state.particlesCtx = cv.getContext('2d');
      } else if (l.kind === 'image') {
        var img = document.createElement('img');
        img.alt = '';
        img.draggable = false;
        img.decoding = 'async';
        if (l.asset && state.assets[l.asset]) img.src = state.assets[l.asset];
        el.appendChild(img);
        el.setAttribute('data-anchor', safeEnum(p.anchor, ['top', 'bottom', 'left', 'right', 'center'], 'center'));
        el.setAttribute('data-fit', safeEnum(p.fit, ['cover', 'contain', 'fill'], 'cover'));
        el.setAttribute('data-motion', safeEnum(p.motion, ['none', 'float', 'sway', 'drive', 'breathe', 'rotate'], 'none'));
        el.style.setProperty('--sk-img-scale', String(safeNum(p.scale, 0.1, 4.0, 1.0)));
      } else if (l.kind === 'waves') {
        var bands = Math.round(safeNum(p.bands, 1, 12, 5));
        el.style.setProperty('--sk-wave-amp', String(safeNum(p.amplitude, 0, 1, 0.3)));
        for (var wv = 0; wv < bands; wv++) {
          var ws = document.createElement('span');
          ws.className = 'skin-wave';
          el.appendChild(ws);
        }
      } else if (l.kind === 'bokeh') {
        for (var bk = 0; bk < 7; bk++) { var bs = document.createElement('span'); bs.className = 'skin-bokeh-dot'; el.appendChild(bs); }
      } else if (l.kind === 'starfield') {
        var sc = Math.round(safeNum(p.count, 8, 48, 24));
        for (var si = 0; si < sc; si++) { var st = document.createElement('span'); st.className = 'skin-star'; el.appendChild(st); }
      } else if (l.kind === 'orbit') {
        var oc = Math.max(2, Math.round(safeNum(p.bands, 1, 12, 3)));
        for (var oi = 0; oi < oc; oi++) { var os = document.createElement('span'); os.className = 'skin-orbit-ring'; el.appendChild(os); }
      } else if (l.kind === 'mesh' || l.kind === 'grain') {
        var cell = document.createElement('span'); cell.className = 'skin-mesh-cell'; el.appendChild(cell);
      } else if (l.kind === 'beam' || l.kind === 'horizon') {
        var line = document.createElement('span'); line.className = l.kind === 'beam' ? 'skin-beam-line' : 'skin-horizon-line'; el.appendChild(line);
        if (p.angle != null) el.style.setProperty('--sk-angle', String(safeNum(p.angle, -180, 180, 0)) + 'deg');
        if (p.size != null) el.style.setProperty('--sk-size', String(safeNum(p.size, 0.1, 3.0, 1.0)));
        if (p.amplitude != null) el.style.setProperty('--sk-wave-amp', String(safeNum(p.amplitude, 0, 1, 0.4)));
      } else if (p.softness != null) {
        el.style.setProperty('--sk-softness', String(safeNum(p.softness, 0, 1, 0.5)));
      }
      stage.appendChild(el);
      state.layers[l.id] = el;
    }
    if (state.particles) initParticles(m);
    if (m.renderer === 'vector3d' && m.scene && window.SkinRenderer && typeof window.SkinRenderer.mount === 'function') {
      try {
        var inst = window.SkinRenderer.mount(stage, m, {
          assets: state.assets || {},
          getTilt: function () { return { x: state.tiltX, y: state.tiltY }; },
          onFallback: function (reason) { state.rendererError = String(reason || ''); }
        });
        state.sceneMounted = !!inst;
        if (!inst) state.rendererError = 'fallback';
      } catch (err) {
        state.sceneMounted = false;
        state.rendererError = String(err && err.message || err);
      }
    }
  }

  function resizeParticlesCanvas() {
    var cv = state.particles;
    if (!cv) return;
    var dpr = Math.min(2, window.devicePixelRatio || 1);
    var w = Math.max(1, window.innerWidth);
    var h = Math.max(1, window.innerHeight);
    cv.width = Math.round(w * dpr);
    cv.height = Math.round(h * dpr);
    if (state.particlesCtx) state.particlesCtx.setTransform(dpr, 0, 0, dpr, 0, 0);
  }

  function initParticles(m) {
    resizeParticlesCanvas();
    var player = null;
    var ls = Array.isArray(m.layers) ? m.layers : [];
    for (var li = 0; li < ls.length; li++) {
      if (ls[li].kind === 'particles') { player = (ls[li].params && typeof ls[li].params === 'object') ? ls[li].params : {}; break; }
    }
    var count = Math.round(safeNum(player && player.count, 8, 48, 26));
    var p = (m.palette || {});
    var colors = [p.accent || '#FF7EB6', p.accent2 || '#5CE1E6', p.glow || '#FF9E7A', p.text || '#FFF1E0'];
    var rnd = (function (seed) {
      var s = (seed >>> 0) || 1;
      return function () { s = (s * 1664525 + 1013904223) >>> 0; return s / 4294967296; };
    })(hashString(m.id));
    state.particlesList = [];
    for (var i = 0; i < count; i++) {
      state.particlesList.push({
        x: rnd() * window.innerWidth,
        y: rnd() * window.innerHeight,
        r: 1.2 + rnd() * 3.4,
        vx: (rnd() - 0.5) * 0.35,
        vy: -0.12 - rnd() * 0.35,
        phase: rnd() * Math.PI * 2,
        color: colors[i % colors.length]
      });
    }
    state.bursts = [];
    if (reducedMotion()) { drawParticles(0, true); return; }
    startParticles();
  }

  function hashString(s) {
    var h = 2166136261;
    for (var i = 0; i < s.length; i++) { h ^= s.charCodeAt(i); h = Math.imul(h, 16777619); }
    return h >>> 0;
  }

  function drawParticles(ts, once) {
    var cv = state.particles, ctx = state.particlesCtx;
    if (!cv || !ctx) return;
    var w = window.innerWidth, h = window.innerHeight;
    ctx.clearRect(0, 0, w, h);
    var list = state.particlesList;
    for (var i = 0; i < list.length; i++) {
      var p = list[i];
      if (!once) {
        p.x += p.vx; p.y += p.vy;
        if (p.y < -12) { p.y = h + 10; p.x = (p.x * 1.37 + 53) % w; }
        if (p.x < -12) p.x = w + 10;
        if (p.x > w + 12) p.x = -10;
      }
      var tw = 0.45 + 0.35 * Math.sin((ts || 0) * 0.0016 + p.phase);
      ctx.globalAlpha = clamp(tw * 0.65, 0.05, 0.8);
      ctx.fillStyle = p.color;
      ctx.beginPath();
      ctx.arc(p.x + state.tiltX * 10, p.y + state.tiltY * 6, p.r, 0, Math.PI * 2);
      ctx.fill();
    }
    for (var b = state.bursts.length - 1; b >= 0; b--) {
      var q = state.bursts[b];
      q.x += q.vx; q.y += q.vy; q.vy += 0.035; q.life -= 0.022;
      if (q.life <= 0) { state.bursts.splice(b, 1); continue; }
      ctx.globalAlpha = clamp(q.life, 0, 1) * 0.8;
      ctx.fillStyle = q.color;
      ctx.beginPath();
      ctx.arc(q.x, q.y, q.r * q.life, 0, Math.PI * 2);
      ctx.fill();
    }
    ctx.globalAlpha = 1;
  }

  function startParticles() {
    if (state.raf || !state.particles) return;
    function tick(ts) {
      if (!state.particles) { state.raf = 0; return; }
      if (document.visibilityState === 'visible') drawParticles(ts, false);
      state.raf = window.requestAnimationFrame(tick);
    }
    state.raf = window.requestAnimationFrame(tick);
  }

  function stopParticles() {
    if (state.raf) { window.cancelAnimationFrame(state.raf); state.raf = 0; }
  }

  /* ---------------------------------------------------------------------- *
   *  Reactions and effects
   * ---------------------------------------------------------------------- */

  function fire(trigger, data) {
    if (!state.manifest) return;
    var list = Array.isArray(state.manifest.reactions) ? state.manifest.reactions : [];
    for (var i = 0; i < list.length; i++) {
      if (list[i].trigger === trigger) applyReaction(list[i], data || {});
    }
    var scene = state.manifest.scene;
    if (scene && window.SkinRenderer && typeof window.SkinRenderer.fire === 'function') {
      var sr = Array.isArray(scene.reactions) ? scene.reactions : [];
      for (var si = 0; si < sr.length; si++) {
        if (sr[si] && sr[si].trigger === trigger) {
          try {
            window.SkinRenderer.fire(String(sr[si].effect || ''), String(sr[si].target || ''), clamp(Number(sr[si].strength) || 1, 0, 2));
          } catch (_) { /* renderer fallback */ }
        }
      }
    }
  }

  function pulseClass(el, cls, ms) {
    if (!el) return;
    el.classList.remove(cls);
    void el.offsetWidth;
    el.classList.add(cls);
    setTimeout(function () { el.classList.remove(cls); }, ms);
  }
  function pseudoTarget(name) {
    if (name === '@tiles') return document.getElementById('home-tiles') || state.stage;
    if (name === '@active-tile') return document.querySelector('#home-tiles .is-active, #home-tiles [aria-current="true"]') || document.getElementById('home-tiles') || state.stage;
    if (name === '@home-hero') return document.getElementById('home-hero') || document.body;
    if (name === '@topbar') return document.querySelector('.topbar, header') || document.body;
    return document.body;
  }
  function applyReaction(r, data) {
    var strength = clamp(Number(r.strength) || 1, 0, 2);
    var now = Date.now();
    var key = String(r.trigger || '') + '|' + String(r.effect || '') + '|' + String(r.target || '');
    var cd = clamp(Number(r.cooldown_ms) || 0, 0, 5000);
    if (cd > 0 && state.lastReaction[key] && now - state.lastReaction[key] < cd) return;
    state.lastReaction[key] = now;
    var dur = Math.round(clamp(Number(r.duration_ms) || 500, 120, 1500));
    var sceneSpec = state.manifest && state.manifest.scene;
    if (sceneSpec && window.SkinRenderer && typeof window.SkinRenderer.fire === 'function') {
      var sceneNodeIds = {};
      var snodes = Array.isArray(sceneSpec.nodes) ? sceneSpec.nodes : [];
      for (var sni = 0; sni < snodes.length; sni++) { if (snodes[sni] && snodes[sni].id) sceneNodeIds[snodes[sni].id] = true; }
      var isSceneTarget = !!(r.target && sceneNodeIds[r.target]);
      if (isSceneTarget) {
        try { window.SkinRenderer.fire(String(r.effect || ''), String(r.target), strength); } catch (_) { /* ignore */ }
      }
    }
    var target = null;
    if (r.target) {
      if (String(r.target).charAt(0) === '@') target = pseudoTarget(String(r.target));
      else target = state.layers[r.target] || null;
    }
    var stage = state.stage;
    if (!stage) return;
    var g = target || stage;
    if (r.effect === 'ripple') {
      var el = document.createElement('span');
      el.className = 'skin-ripple';
      el.style.left = Math.round(data.x || window.innerWidth / 2) + 'px';
      el.style.top = Math.round(data.y || window.innerHeight / 2) + 'px';
      el.style.opacity = String(clamp(0.9 * strength, 0.25, 1));
      stage.appendChild(el);
      setTimeout(function () { if (el.parentNode) el.parentNode.removeChild(el); }, 680);
    } else if (r.effect === 'glow-pulse') {
      pulseClass(g, 'is-glow-pulse', dur);
    } else if (r.effect === 'color-flash') {
      pulseClass(document.body, 'skin-color-flash', dur);
    } else if (r.effect === 'particle-burst') {
      var p = (state.manifest.palette || {});
      var colors = [p.accent || '#FF7EB6', p.accent2 || '#5CE1E6', p.glow || '#FF9E7A'];
      var cx = data.x || window.innerWidth / 2, cy = data.y || window.innerHeight / 2;
      var n = Math.round(8 + 10 * strength);
      for (var i = 0; i < n; i++) {
        var a = (Math.PI * 2 * i) / n + Math.random() * 0.4;
        var sp = 1.2 + Math.random() * 2.4 * strength;
        state.bursts.push({ x: cx, y: cy, vx: Math.cos(a) * sp, vy: Math.sin(a) * sp - 1.2, r: 2 + Math.random() * 3, life: 1, color: colors[i % colors.length] });
      }
      if (state.bursts.length > 90) state.bursts.splice(0, state.bursts.length - 90);
      if (reducedMotion()) drawParticles(0, true);
    } else if (r.effect === 'screen-shimmer') {
      pulseClass(stage, 'skin-shimmer', dur);
    } else if (r.effect === 'scan-sweep') {
      var s = null;
      for (var k in state.layers) if (state.layers[k].classList.contains('skin-kind-scanlines')) s = state.layers[k];
      if (s) pulseClass(s, 'is-scan-sweep', dur);
    } else if (r.effect === 'neon-flicker') {
      pulseClass(target || stage, 'is-neon-flicker', dur);
    } else if (r.effect === 'palm-sway') {
      var palms = target;
      if (!palms) for (var pk in state.layers) if (state.layers[pk].classList.contains('skin-kind-palms')) { palms = state.layers[pk]; break; }
      pulseClass(palms || stage, 'is-glow-pulse', dur);
    } else {
      var map = {
        'wave-pulse': 'is-wave-pulse', 'orbit-spin': 'is-orbit-spin', 'star-twinkle': 'is-star-twinkle',
        'shockwave': 'is-shockwave', 'tile-bounce': 'is-tile-bounce', 'shine-sweep': 'is-shine-sweep',
        'hue-shift': 'is-hue-shift', 'zoom-pulse': 'is-zoom-pulse', 'focus-beacon': 'is-focus-beacon',
        'particle-magnet': 'is-particle-magnet'
      };
      if (map[r.effect]) pulseClass(g, map[r.effect], dur);
    }
  }

  function setTilt(x, y) {
    state.tiltX = x; state.tiltY = y;
    var root = document.documentElement;
    root.style.setProperty('--sk-tilt-x', String(Math.round(x * 1000) / 1000));
    root.style.setProperty('--sk-tilt-y', String(Math.round(y * 1000) / 1000));
  }

  /* ---------------------------------------------------------------------- *
   *  Live input polling -> reactions + spatial sound
   * ---------------------------------------------------------------------- */

  function stopPoll() {
    if (state.pollTimer) { clearTimeout(state.pollTimer); state.pollTimer = 0; }
  }

  function schedulePoll() {
    if (!state.activeId || state.activeId === 'default') return;
    if (state.pollTimer) return;
    state.pollTimer = setTimeout(function () {
      state.pollTimer = 0;
      pollLive();
    }, 190);
  }

  function pushSceneEnergy() {
    var scene = state.manifest && state.manifest.scene;
    if (!scene || !scene.audio_reactive || scene.audio_reactive.enabled === false) return;
    if (!window.SkinRenderer || typeof window.SkinRenderer.setEnergy !== 'function') return;
    var now = Date.now();
    if (!state.visBusy && now - state.visLast >= 900 && token()) {
      state.visBusy = true;
      state.visLast = now;
      fetch('/api/audio/visualizer', { headers: { 'X-DSM-Token': token() }, cache: 'no-store', credentials: 'omit' })
        .then(function (r) { return r.ok ? r.json() : null; })
        .then(function (data) {
          var v = data && data.visualizer ? data.visualizer : null;
          if (v && v.bands) {
            state.visEnergy = {
              low: clamp(Number(v.bands.low) || 0, 0, 1),
              mid: clamp(Number(v.bands.mid) || 0, 0, 1),
              high: clamp(Number(v.bands.high) || 0, 0, 1),
              energy: clamp(Number(v.energy) || 0, 0, 1)
            };
          }
        })
        .catch(function () { /* keep previous envelope */ })
        .then(function () { state.visBusy = false; });
    }
    var e = state.visEnergy || { low: 0.26, mid: 0.26, high: 0.26, energy: 0.26 };
    try { window.SkinRenderer.setEnergy(e.low, e.mid, e.high, e.energy); } catch (_) { /* ignore */ }
  }

  async function pollLive() {
    if (!state.activeId || state.activeId === 'default' || document.visibilityState !== 'visible' || state.pollBusy) {
      if (state.activeId && state.activeId !== 'default' && document.visibilityState === 'visible') schedulePoll();
      return;
    }
    if (!token()) { schedulePoll(); return; }
    state.pollBusy = true;
    try {
      var res = await fetch('/api/live', { headers: { 'X-DSM-Token': token() }, cache: 'no-store', credentials: 'omit' });
      if (res.ok) {
        var data = await res.json();
        state.liveCount++;
        processLive(data && data.live ? data.live : null);
        pushSceneEnergy();
      }
    } catch (_) { /* keep quiet; next tick retries */ }
    state.pollBusy = false;
    schedulePoll();
  }

  function triggerForPressed(name) {
    if (name === 'touch_click') return 'button-touchpad';
    if (name.indexOf('dpad_') === 0) return name.replace('_', '-');
    return 'button-' + name;
  }
  function processLive(live) {
    if (!live || !state.manifest) return;
    var pressed = Array.isArray(live.pressed) ? live.pressed : [];
    var seen = {};
    for (var i = 0; i < pressed.length; i++) {
      var name = String(pressed[i]);
      seen[name] = true;
      if (!state.prevPressed[name]) {
        fire(triggerForPressed(name), { x: window.innerWidth / 2, y: window.innerHeight / 2 });
        fire('button-any', { x: window.innerWidth / 2, y: window.innerHeight / 2 });
      }
    }
    state.prevPressed = seen;

    var lx = clamp(((Number(live.lx) || 128) - 128) / 127, -1, 1);
    var ly = clamp(((Number(live.ly) || 128) - 128) / 127, -1, 1);
    var rx = clamp(((Number(live.rx) || 128) - 128) / 127, -1, 1);
    var ry = clamp(((Number(live.ry) || 128) - 128) / 127, -1, 1);
    var tx = Math.abs(lx) > 0.12 ? lx : rx * 0.45;
    var ty = Math.abs(ly) > 0.12 ? ly : ry * 0.45;
    if (Math.abs(tx) < 0.06) tx = 0;
    if (Math.abs(ty) < 0.06) ty = 0;
    setTilt(tx, ty);
    if (Math.abs(tx) > 0.18 || Math.abs(ty) > 0.18) {
      fire('stick-left', { x: window.innerWidth / 2 + tx * 120, y: window.innerHeight / 2 + ty * 80 });
      var now = Date.now();
      if (now - state.lastTiltSound > 650) {
        state.lastTiltSound = now;
        sendSound('spatial', clamp(tx * 0.85, -1, 1));
      }
    }
    var rActive = Math.abs(rx) > 0.25 || Math.abs(ry) > 0.25;
    if (rActive && !state.rightStickActive) {
      fire('stick-right', { x: window.innerWidth / 2 + rx * 120, y: window.innerHeight / 2 + ry * 80 });
    }
    state.rightStickActive = rActive;

    if (state.prevConnected !== null && state.prevConnected !== !!live.connected) {
      fire(live.connected ? 'connected' : 'disconnected', {});
    }
    state.prevConnected = !!live.connected;

    var batt = live.battery && typeof live.battery.percent === 'number' ? live.battery.percent : null;
    var bstate = live.battery && live.battery.state ? String(live.battery.state) : '';
    var charging = bstate === 'charging';
    if (charging && state.prevBatteryState !== 'charging') {
      fire('charging-start', {});
      fire('charging', {});
    } else if (!charging && state.prevBatteryState === 'charging') {
      fire('charging-stop', {});
    }
    state.prevBatteryState = bstate;
    if (batt != null) {
      if (batt <= 15 && !state.lowBatt) { state.lowBatt = true; fire('battery-low', {}); }
      else if (batt > 25) state.lowBatt = false;
      var full = batt >= 100;
      if (full && !state.prevBattFull) fire('battery-full', {});
      state.prevBattFull = full;
    }
  }

  /* ---------------------------------------------------------------------- *
   *  Skin soundscape (host Audio Engine via API)
   * ---------------------------------------------------------------------- */

  var UI_CUE_KINDS = ['click', 'hover', 'focus', 'toggle', 'confirm', 'back', 'error', 'tile-open', 'tile-close',
    'dialog-open', 'dialog-close', 'transition', 'suspend-down', 'resume-up'];
  function soundAllowed(kind) {
    if (!state.soundOn || !state.activeId || state.activeId === 'default' || !state.manifest) return false;
    var a = state.manifest.audio || {};
    if (a.enabled === false) return false;
    if (UI_CUE_KINDS.indexOf(kind) >= 0 && a.ui === false) return false;
    if (kind === 'spatial' && a.spatial === false) return false;
    // Autoplay policy (SKINS-V2 §3): power-on/off/splash are allowed once on a
    // visible launch; ambient and UI/spatial hooks only after the first gesture.
    if (kind !== 'power-on' && kind !== 'power-off' && kind !== 'splash') {
      if (document.visibilityState !== 'visible') return false;
      if (!state.userGestured) return false;
    }
    return true;
  }

  function sendSound(kind, pan) {
    if (!token()) return Promise.resolve(null);
    return fetch('/api/skins/audio', {
      method: 'POST',
      headers: { 'X-DSM-Token': token(), 'Content-Type': 'application/json' },
      cache: 'no-store', credentials: 'omit',
      body: JSON.stringify({ kind: kind, pan: typeof pan === 'number' ? pan : 0 })
    }).then(function (r) { return r.json().catch(function () { return null; }); }).catch(function () { return null; });
  }

  function playSound(kind, pan) {
    if (!soundAllowed(kind)) return;
    var now = Date.now();
    var minGap = 0;
    if (kind === 'hover' || kind === 'focus') minGap = 140;
    else if (kind === 'click' || kind === 'toggle' || kind === 'confirm' || kind === 'back' || kind === 'error') minGap = 70;
    else if (kind === 'transition' || kind === 'tile-open' || kind === 'tile-close' || kind === 'dialog-open' || kind === 'dialog-close') minGap = 160;
    if (minGap && now - (state.lastSound[kind] || 0) < minGap) return;
    state.lastSound[kind] = now;
    sendSound(kind, pan);
  }
  function hookCue(name, fallback) {
    var a = state.manifest && state.manifest.audio ? state.manifest.audio : {};
    var hooks = (a.hooks && typeof a.hooks === 'object') ? a.hooks : {};
    var cue = hooks[name];
    return (typeof cue === 'string' && cue) ? cue : fallback;
  }
  function playHook(name, fallback, pan) {
    var cue = hookCue(name, fallback || name);
    if (cue) playSound(cue, pan);
  }

  /* ---------------------------------------------------------------------- *
   *  Settings card (Settings -> Appearance)
   * ---------------------------------------------------------------------- */

  function cardHtml() {
    return '' +
      '<div class="skin-card-head"><span class="el-mini-label">' + esc(t('Шкурка (анимация)', 'Skin (animated)')) + '</span>' +
      '<span class="hint">' + esc(t('Как в WinAMP: слои, 3D-параллакс, реакции на геймпад и звук оболочки', 'WinAMP-like layers, 3D parallax, gamepad reactions and shell sound')) + '</span></div>' +
      '<div class="skin-row">' +
        '<select id="skin-select" class="select" aria-label="' + esc(t('Шкурка', 'Skin')) + '"></select>' +
        '<button type="button" class="btn btn-soft btn-sm" id="skin-import-btn">' + esc(t('Импорт ZIP…', 'Import ZIP…')) + '</button>' +
        '<input type="file" id="skin-import-file" accept=".zip,application/zip" hidden>' +
        '<button type="button" class="btn btn-ghost btn-sm" id="skin-delete-btn">' + esc(t('Удалить', 'Delete')) + '</button>' +
      '</div>' +
      '<div class="skin-row skin-preview-row">' +
        '<select id="skin-preview-kind" class="select skin-preview-kind" aria-label="' + esc(t('Звук для прослушивания', 'Sound to preview')) + '">' +
          '<option value="splash">' + esc(t('Заставка', 'Splash')) + '</option>' +
          '<option value="power-on">' + esc(t('Включение', 'Power on')) + '</option>' +
          '<option value="power-off">' + esc(t('Выключение', 'Power off')) + '</option>' +
          '<option value="click">' + esc(t('Клик', 'Click')) + '</option>' +
          '<option value="transition">' + esc(t('Переход', 'Transition')) + '</option>' +
          '<option value="error">' + esc(t('Ошибка', 'Error')) + '</option>' +
          '<option value="ambient">' + esc(t('Эмбиент', 'Ambient')) + '</option>' +
        '</select>' +
        '<button type="button" class="btn btn-ghost btn-sm" id="skin-preview-btn">' + esc(t('Послушать', 'Preview sound')) + '</button>' +
      '</div>' +
      '<div class="skin-row skin-volume-row">' +
        '<span class="el-mini-label">' + esc(t('Громкость оболочки', 'Shell volume')) + '</span>' +
        '<input type="range" id="skin-volume" min="0" max="100" step="5" value="60" aria-label="' + esc(t('Громкость оболочки', 'Shell volume')) + '">' +
        '<span class="skin-volume-val" id="skin-volume-val">60%</span>' +
      '</div>' +
      '<div class="skin-preview-strip" id="skin-preview-strip" aria-hidden="true"></div>' +
      '<label class="switch-row"><span class="switch"><input type="checkbox" id="skin-sound-toggle"><span class="switch-track"></span></span>' +
        '<span class="switch-copy"><b>' + esc(t('Звук оболочки (Audio Engine)', 'Shell sound (Audio Engine)')) + '</b>' +
        '<small>' + esc(t('Эмбиент, клики, пространственные эффекты, заставка и power-on/off; всё генерируется движком.', 'Ambient, clicks, spatial effects, splash and power-on/off; all generated by the engine.')) + '</small></span></label>' +
      '<p class="hint" id="skin-status"></p>';
  }

  function mountCard() {
    var look = document.getElementById('sys-look-card');
    if (!look) return;
    var field = document.getElementById('sys-skins-field');
    if (!field) {
      field = document.createElement('div');
      field.className = 'mini-field sys-span2 sys-skins-field';
      field.id = 'sys-skins-field';
      field.innerHTML = cardHtml();
      look.appendChild(field);
    }
    updateCard();
  }

  function updateCard() {
    var field = document.getElementById('sys-skins-field');
    if (!field) return;
    var cat = state.catalog;
    var sel = document.getElementById('skin-select');
    if (sel) {
      var active = cat ? (cat.active || 'default') : 'default';
      var html = '<option value="default">' + esc(t('Без шкурки (по умолчанию)', 'No skin (default)')) + '</option>';
      var skins = (cat && Array.isArray(cat.skins)) ? cat.skins : [];
      for (var i = 0; i < skins.length; i++) {
        var s = skins[i];
        html += '<option value="' + esc(s.id) + '">' + esc(s.name) + (s.builtin ? ' · ' + esc(t('встроенная', 'built-in')) : '') + '</option>';
      }
      if (sel.innerHTML !== html) sel.innerHTML = html;
      sel.value = active;
      var item = null;
      for (var j = 0; j < skins.length; j++) if (skins[j].id === active) item = skins[j];
      var del = document.getElementById('skin-delete-btn');
      if (del) del.disabled = !item || !!item.builtin || active === 'default';
      var prev = document.getElementById('skin-preview-btn');
      if (prev) prev.disabled = active === 'default';
      var strip = document.getElementById('skin-preview-strip');
      if (strip) {
        strip.innerHTML = '';
        if (item && item.manifest && item.manifest.palette) {
          var p = item.manifest.palette;
          [p.bg2, p.accent, p.glow, p.accent2, p.surface].forEach(function (c) {
            var sp = document.createElement('span'); sp.style.background = c; strip.appendChild(sp);
          });
        }
      }
      var st = document.getElementById('skin-status');
      if (st) {
        var text = '';
        if (item && item.manifest) {
          var m = item.manifest;
          var desc = isEn() ? (m.description_en || m.description_ru) : (m.description_ru || m.description_en);
          text = m.name + ' v' + m.version + ' · ' + m.author + ' · ' + m.license + ' · ' +
            (m.layers ? m.layers.length : 0) + ' ' + t('слоёв', 'layers') + ' · ' +
            (m.reactions ? m.reactions.length : 0) + ' ' + t('реакций', 'reactions') +
            ' · API v' + (Number(m.schema_version) || 2) + (Number(m.source_schema) === 1 ? t(' (из v1)', ' (from v1)') : '') +
            (m.motion && m.motion.pack ? ' · ' + t('motion ', 'motion ') + m.motion.pack : '') +
            (m.shell && m.shell.home && m.shell.home.layout ? ' · ' + t('home ', 'home ') + m.shell.home.layout : '') +
            (desc ? ' — ' + desc : '');
        } else {
          text = t('Шкурка выключена: используется стандартное оформление.', 'No skin active: standard appearance is used.');
        }
        if (cat && cat.workshop) {
          var wsNote = isEn() ? (cat.workshop.note_en || '') : (cat.workshop.note_ru || cat.workshop.note || '');
          if (wsNote) text += ' · ' + wsNote;
        }
        if (state.message) text += ' · ' + state.message;
        if (state.error) text += ' · ' + t('Ошибка: ', 'Error: ') + state.error;
        st.textContent = text;
      }
    }
    var snd = document.getElementById('skin-sound-toggle');
    if (snd) snd.checked = !!(cat && cat.skin_sounds !== false);
    var pv = document.getElementById('skin-preview-kind');
    if (pv) pv.value = state.previewKind || 'splash';
    var vol = document.getElementById('skin-volume');
    var volVal = cat && typeof cat.skin_volume === 'number' ? cat.skin_volume : 60;
    if (vol) vol.value = String(volVal);
    var volText = document.getElementById('skin-volume-val');
    if (volText) volText.textContent = Math.round(Number(vol ? vol.value : volVal)) + '%';
  }

  function ensureSystemObserver() {
    if (typeof MutationObserver === 'undefined' || !document.body) return;
    var obs = new MutationObserver(function () {
      if (document.getElementById('sys-look-card') && !document.getElementById('sys-skins-field')) mountCard();
    });
    obs.observe(document.body, { childList: true, subtree: true });
  }

  function onSkinFile(ev) {
    var input = ev.target;
    if (!input || input.id !== 'skin-import-file' || !input.files || !input.files[0]) return;
    var file = input.files[0];
    state.message = t('Проверяем и устанавливаем…', 'Validating and installing…');
    state.error = '';
    updateCard();
    if (file.size > 8 * 1024 * 1024) {
      state.error = t('ZIP больше 8 МБ', 'ZIP is larger than 8 MB');
      state.message = '';
      updateCard();
      return;
    }
    var reader = new FileReader();
    reader.onload = function () {
      // P2 dry-run: validate and normalise in memory before writing anything.
      api('/api/skins/validate', { method: 'POST', raw: reader.result, contentType: 'application/zip' }).then(function (report) {
        state.message = t('Проверка пройдена (v', 'Validation passed (v') + String(report.source_schema || 2) + t('), устанавливаем…', '), installing…');
        updateCard();
        return api('/api/skins/import', { method: 'POST', raw: reader.result, contentType: 'application/zip' });
      }).then(function (data) {
        state.catalog = data.catalog;
        state.message = t('Установлена: ', 'Installed: ') + data.installed.name;
        state.error = '';
        updateCard();
        activateSkin(data.installed.id);
      }).catch(function (err) {
        state.error = String(err && err.message || err);
        state.message = '';
        updateCard();
      });
    };
    reader.onerror = function () {
      state.error = t('Не удалось прочитать файл', 'Could not read the file');
      state.message = '';
      updateCard();
    };
    reader.readAsArrayBuffer(file);
    try { input.value = ''; } catch (_) { /* ignore */ }
  }

  function refreshLive() {
    if (!token()) return Promise.resolve();
    return api('/api/skins').then(function (cat) {
      state.catalog = cat;
      updateCard();
    }).catch(function () {});
  }

  async function refreshAll() {
    if (!token()) return;
    try {
      state.catalog = await api('/api/skins');
      await applyCatalog();
      mountCard();
    } catch (err) {
      state.error = String(err && err.message || err);
      updateCard();
    }
  }

  function activateSkin(id) {
    var prev = state.activeId;
    state.message = t('Применяем…', 'Applying…');
    state.error = '';
    updateCard();
    var prevAudio = (state.manifest && state.manifest.audio) || {};
    if (prev && prev !== 'default' && prev !== id && state.soundOn && prevAudio.enabled !== false) sendSound('power-off', 0);
    if (prev && prev !== 'default' && prev !== id) sendSound('ambient-stop', 0);
    if (id === 'default' && prev && prev !== 'default' && state.soundOn && prevAudio.enabled !== false) {
      sendSound('power-off', 0);
      sendSound('ambient-stop', 0);
    }
    api('/api/skins/activate', { method: 'POST', body: { id: id } }).then(function (data) {
      state.catalog = data.catalog;
      state.message = '';
      state.error = '';
      applyCatalog({ autoSound: false }).then(function () {
        if (id !== 'default' && state.soundOn) {
          var nextAudio = (state.manifest && state.manifest.audio) || {};
          if (nextAudio.enabled !== false && document.visibilityState === 'visible') sendSound('power-on', 0);
          if (nextAudio.enabled !== false && nextAudio.ambient && state.userGestured) {
            setTimeout(function () { if (state.activeId === id && soundAllowed('ambient')) sendSound('ambient', 0); }, 760);
          }
        }
        updateCard();
      });
    }).catch(function (err) {
      state.error = String(err && err.message || err);
      state.message = '';
      updateCard();
    });
  }

  function deleteActiveSkin() {
    var id = state.activeId;
    if (!id || id === 'default') return;
    api('/api/skins/delete', { method: 'POST', body: { id: id } }).then(function (data) {
      state.catalog = data.catalog;
      state.message = t('Шкурка удалена', 'Skin deleted');
      state.error = '';
      applyCatalog().then(updateCard);
    }).catch(function (err) {
      state.error = String(err && err.message || err);
      updateCard();
    });
  }

  /* ---------------------------------------------------------------------- *
   *  Apply catalog / active manifest
   * ---------------------------------------------------------------------- */

  async function applyCatalog(opts) {
    opts = opts || {};
    var autoSound = opts.autoSound !== false;
    var cat = state.catalog;
    if (!cat) return;
    state.soundOn = cat.skin_sounds !== false;
    var activeId = cat.active || 'default';
    if (activeId === 'default') {
      var had = state.activeId;
      teardownStage();
      state.activeId = 'default';
      if (had && had !== 'default' && state.soundOn) sendSound('ambient-stop', 0);
      updateCard();
      return;
    }
    var item = null;
    var skins = Array.isArray(cat.skins) ? cat.skins : [];
    for (var i = 0; i < skins.length; i++) if (skins[i].id === activeId) item = skins[i];
    if (!item || !item.manifest) {
      teardownStage();
      state.activeId = 'default';
      updateCard();
      return;
    }
    var key = JSON.stringify(item.manifest);
    if (state.activeId === activeId && state.manifestKey === key && state.stage && state.stage.childElementCount > 0) {
      updateCard();
      return;
    }
    teardownStage();
    state.activeId = activeId;
    state.manifest = item.manifest;
    state.manifestKey = key;
    state.prevPressed = {};
    await loadAssets(item.manifest);
    if (state.activeId !== activeId || !state.manifest) return;
    applyPalette(item.manifest);
    applyTokens(item.manifest);
    renderStage(item.manifest);
    var audio = item.manifest.audio || {};
    if (autoSound && state.soundOn && audio.enabled !== false) {
      if (!state.splashPlayed && document.visibilityState === 'visible') {
        state.splashPlayed = true;
        setTimeout(function () { if (state.activeId === activeId && document.visibilityState === 'visible') sendSound('splash', 0); }, 220);
      }
      if (audio.ambient && state.userGestured && document.visibilityState === 'visible') {
        setTimeout(function () { if (state.activeId === activeId && soundAllowed('ambient')) sendSound('ambient', 0); }, 700);
      }
    }
    schedulePoll();
    updateCard();
  }

  /* ---------------------------------------------------------------------- *
   *  Global events: UI sounds, reactions, screen changes
   * ---------------------------------------------------------------------- */

  var lastScreenKey = '';
  function wireGlobal() {
    document.addEventListener('click', function (ev) {
      var tgt = ev.target;
      if (!tgt || !tgt.closest) return;
      var skinBtn = tgt.closest('#skin-import-btn');
      if (skinBtn) { var file = document.getElementById('skin-import-file'); if (file) file.click(); return; }
      if (tgt.closest('#skin-delete-btn')) { deleteActiveSkin(); return; }
      if (tgt.closest('#skin-preview-btn')) {
        if (state.activeId && state.activeId !== 'default') {
          var kind = (state.previewKind || 'splash');
          var names = { 'splash': t('заставки', 'splash'), 'power-on': t('включения', 'power on'), 'power-off': t('выключения', 'power off'), 'click': t('клик', 'click'), 'transition': t('переход', 'transition'), 'error': t('ошибка', 'error'), 'ambient': t('эмбиент', 'ambient') };
          state.message = t('Звук ', 'Sound ') + (names[kind] || kind) + '…';
          sendSound(kind, 0);
          setTimeout(function () { state.message = ''; updateCard(); }, 1400);
          updateCard();
        }
        return;
      }
      var nav = tgt.closest('.nav-item, .sys-tab, [data-ui-mode], [data-hdr-theme], [data-lang]');
      if (nav) {
        fire('screen-change', { x: ev.clientX, y: ev.clientY });
        playHook('back', 'transition', 0);
        return;
      }
      if (tgt.closest('#hdr-lang-seg [data-lang], [data-lang]')) {
        setTimeout(function () { updateCard(); }, 180);
      }
      if (tgt.closest('button, .btn, .card, a, label, select')) {
        fire('click', { x: ev.clientX, y: ev.clientY });
        if (tgt.closest('button, .btn, [role="button"]')) {
          fire('button-any', { x: ev.clientX, y: ev.clientY });
          if (tgt.closest('.btn-primary, [data-confirm], #sys-reloc-confirm')) playHook('confirm', 'confirm', 0);
          else playHook('click', 'click', 0);
        }
      }
    }, true);
    document.addEventListener('change', function (ev) {
      var el = ev.target;
      if (!el) return;
      if (el.id === 'skin-select') { activateSkin(el.value || 'default'); return; }
      if (el.id === 'skin-preview-kind') { state.previewKind = el.value || 'splash'; return; }
      if (el.id === 'skin-volume') {
        var v = Math.max(0, Math.min(100, Math.round(Number(el.value) || 0)));
        var vl = document.getElementById('skin-volume-val');
        if (vl) vl.textContent = v + '%';
        api('/api/skins/settings', { method: 'POST', body: { volume: v } }).then(function (data) {
          state.catalog = data.catalog;
          state.error = '';
          updateCard();
        }).catch(function (err) { state.error = String(err && err.message || err); updateCard(); });
        return;
      }
      if (el.id === 'skin-sound-toggle') {
        var on = !!el.checked;
        api('/api/skins/settings', { method: 'POST', body: { sounds: on } }).then(function (data) {
          state.catalog = data.catalog;
          state.soundOn = data.catalog.skin_sounds !== false;
          if (state.soundOn) {
            if (state.manifest && state.manifest.audio && state.manifest.audio.ambient) sendSound('ambient', 0);
          } else {
            sendSound('ambient-stop', 0);
          }
          updateCard();
        }).catch(function (err) { state.error = String(err && err.message || err); updateCard(); });
        return;
      }
      if (el.id === 'skin-import-file') { onSkinFile(ev); return; }
      if (el.matches && el.matches('input[type="checkbox"], select')) playHook('toggle', 'toggle', 0);
      else playHook('click', 'click', 0);
    }, true);
    document.addEventListener('input', function (ev) {
      var el = ev.target;
      if (!el || el.id !== 'skin-volume') return;
      var vl = document.getElementById('skin-volume-val');
      if (vl) vl.textContent = Math.round(Number(el.value) || 0) + '%';
    }, true);
    document.addEventListener('mouseover', function (ev) {
      var tgt = ev.target;
      if (!tgt || !tgt.closest) return;
      if (tgt.closest('button, .btn, .nav-item, .sys-tab, .card')) {
        fire('hover', { x: ev.clientX, y: ev.clientY });
        playHook('focus', 'focus', 0);
      }
    }, true);
    window.addEventListener('resize', function () { resizeParticlesCanvas(); });
    function firstGesture() {
      if (state.userGestured) return;
      state.userGestured = true;
      if (state.manifest && state.manifest.audio && state.manifest.audio.ambient && soundAllowed('ambient')) {
        setTimeout(function () { if (soundAllowed('ambient')) sendSound('ambient', 0); }, 80);
      }
    }
    document.addEventListener('pointerdown', firstGesture, true);
    document.addEventListener('keydown', firstGesture, true);
    function onReducedMotionChange() {
      if (!state.manifest) return;
      applyMotion(state.manifest);
      if (reducedMotion()) { stopParticles(); drawParticles(0, true); }
      else if (state.particles) { startParticles(); }
      if (window.PSShell && typeof window.PSShell.onA11yChange === 'function') window.PSShell.onA11yChange();
    }
    if (reducedMq) {
      try { reducedMq.addEventListener('change', onReducedMotionChange); }
      catch (_) { try { reducedMq.addListener(onReducedMotionChange); } catch (_) { } }
    }
    document.addEventListener('visibilitychange', function () {
      if (document.visibilityState === 'visible') {
        if (window.SkinRenderer && typeof window.SkinRenderer.setPaused === 'function') { try { window.SkinRenderer.setPaused(false); } catch (_) {} }
        if (state.manifest) {
          resizeParticlesCanvas();
          schedulePoll();
          if (!reducedMotion()) startParticles();
          if (state.soundOn && state.userGestured && state.manifest.audio && state.manifest.audio.ambient && soundAllowed('ambient')) {
            sendSound('ambient', 0);
          }
        }
      } else {
        stopParticles();
        stopPoll();
        if (window.SkinRenderer && typeof window.SkinRenderer.setPaused === 'function') { try { window.SkinRenderer.setPaused(true); } catch (_) {} }
        if (state.activeId && state.activeId !== 'default' && token()) sendSound('ambient-stop', 0);
      }
    });
    window.addEventListener('pagehide', function () {
      if (state.activeId && state.activeId !== 'default' && token()) {
        try {
          fetch('/api/skins/audio', {
            method: 'POST', keepalive: true, credentials: 'omit',
            headers: { 'X-DSM-Token': token(), 'Content-Type': 'application/json' },
            body: JSON.stringify({ kind: 'ambient-stop', pan: 0 })
          }).catch(function () {});
        } catch (_) { /* ignore */ }
      }
    });
  }

  /* ---------------------------------------------------------------------- *
   *  Boot
   * ---------------------------------------------------------------------- */

  async function boot() {
    ensureStage();
    ensureSystemObserver();
    if (!token()) {
      setTimeout(boot, 450);
      return;
    }
    try {
      state.catalog = await api('/api/skins');
      await applyCatalog();
      mountCard();
    } catch (err) {
      state.error = String(err && err.message || err);
      setTimeout(boot, 900);
    }
  }

  window.Skins = {
    refresh: refreshAll,
    fire: fire,
    sound: function (kind, pan) { return sendSound(kind, pan); },
    hook: function (name, fallback, pan) { playHook(name, fallback || name, pan); },
    playHook: function (name, fallback, pan) { playHook(name, fallback || name, pan); },
    setTilt: setTilt,
    __test: {
      state: function () {
        return {
          activeId: state.activeId,
          manifestId: state.manifest ? state.manifest.id : null,
          layers: Object.keys(state.layers),
          reactions: state.manifest && state.manifest.reactions ? state.manifest.reactions.length : 0,
          soundOn: state.soundOn,
          catalogCount: state.catalog && state.catalog.skins ? state.catalog.skins.length : 0,
          catalogActive: state.catalog ? state.catalog.active : null,
          skinVolume: state.catalog ? state.catalog.skin_volume : null,
          previewKind: state.previewKind || 'splash',
          hasStage: !!state.stage,
          particles: !!state.particles,
          liveCount: state.liveCount,
          tiltX: state.tiltX,
          tiltY: state.tiltY,
          message: state.message,
          error: state.error,
          hasSettingsCard: !!document.getElementById('sys-skins-field'),
          cardStatus: (document.getElementById('skin-status') || {}).textContent || '',
          apiVersion: state.catalog && state.catalog.skin_api_version ? state.catalog.skin_api_version : 1,
          schemaVersion: state.manifest ? (Number(state.manifest.schema_version) || 0) : 0,
          sourceSchema: state.manifest ? (Number(state.manifest.source_schema) || 0) : 0,
          tokens: state.manifest ? (state.manifest.tokens || null) : null,
          motion: state.manifest ? (state.manifest.motion || null) : null,
          shell: state.manifest ? (state.manifest.shell || null) : null,
          audioPack: state.manifest && state.manifest.audio ? (state.manifest.audio.ui_pack || null) : null,
          spatialMode: state.manifest && state.manifest.audio ? (state.manifest.audio.spatial_mode || null) : null,
          hooks: state.manifest && state.manifest.audio ? (state.manifest.audio.hooks || {}) : {},
          motionData: document.body ? (document.body.getAttribute('data-motion') || '') : '',
          motionScreen: document.body ? (document.body.getAttribute('data-motion-screen') || '') : '',
          density: document.body ? (document.body.getAttribute('data-density') || '') : '',
          shellLayout: document.body ? (document.body.getAttribute('data-shell-layout') || '') : '',
          shellHero: document.body ? (document.body.getAttribute('data-shell-hero') || '') : '',
          sourceSchemaAttr: document.body ? (document.body.getAttribute('data-source-schema') || '') : '',
          reducedMotion: reducedMotion(),
          particleCount: state.particlesList.length,
          cssCard: document.documentElement ? document.documentElement.style.getPropertyValue('--sk-radius-card') : '',
          cssGlassBlur: document.documentElement ? document.documentElement.style.getPropertyValue('--sk-glass-blur') : '',
          cssAccentInk: document.documentElement ? document.documentElement.style.getPropertyValue('--skin-accent-ink') : '',
          cssFocusWidth: document.documentElement ? document.documentElement.style.getPropertyValue('--sk-focus-width') : '',
          reactionCount: Object.keys(state.lastReaction).length,
          perfLevel: document.body ? (document.body.getAttribute('data-perf-level') || 'L0') : 'L0',
          userGestured: state.userGestured,
          renderer: state.manifest ? (state.manifest.renderer || 'css') : 'css',
          rendererState: (window.SkinRenderer && typeof window.SkinRenderer.state === 'function') ? window.SkinRenderer.state() : null,
          sceneMounted: !!state.sceneMounted,
          rendererError: state.rendererError || ''
        };
      }
    }
  };

  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', function () { wireGlobal(); setTimeout(boot, 120); });
  else { wireGlobal(); setTimeout(boot, 120); }
})();
