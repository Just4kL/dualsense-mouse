/* ==========================================================================
 *  Электроника СССР — lightweight LCD game engine (parser + runner + canvas)
 *
 *  Cartridges are compact data + tiny hook functions ("лёгкий код"):
 *    { id, title, label, tag, hint, tickMs, controls, vars, lcd, sounds,
 *      init(g), step(g, dt), ghosts(f, g), render(f, g) }
 *  parseCartridge() validates and normalises a cartridge; Frame collects a
 *  display list (rect/line/circle/ellipse/poly/text/7-seg digits); the canvas
 *  renders a ghost (unlit) layer and the lit LCD ink layer inside a retro
 *  handheld shell. Everything is local/offline; no network, no eval, no audio
 *  yet — cartridges emit sound events through g.sfx(name) for the upcoming
 *  dsm-audio integration.
 * ========================================================================== */
(function () {
  'use strict';

  var ENGINE_VERSION = '1.1.0';
  var LCD_W = 480;
  var LCD_H = 280;
  var CONTROLS = ['left', 'right', 'up', 'down', 'action'];
  var BEST_KEY = 'dsm-electronika-best-v1';
  var registry = new Map();

  function fail(msg) { throw new Error('Electronika: ' + msg); }
  function isFn(v) { return typeof v === 'function'; }
  function isObj(v) { return !!v && typeof v === 'object' && !Array.isArray(v); }
  function clone(v) { return JSON.parse(JSON.stringify(v)); }
  function esc(s) {
    return String(s == null ? '' : s).replace(/[&<>"']/g, function (c) {
      return ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c];
    });
  }
  // RC9.6: canvas labels follow the UI language (English mode).
  function uiEn() {
    try { return !!(window.DSM_I18N && typeof window.DSM_I18N.getLang === 'function' && window.DSM_I18N.getLang() === 'en'); } catch (_) { return false; }
  }
  function uiT(ru, en) { return uiEn() ? en : ru; }
  function uiTr(s) {
    try { return (uiEn() && window.DSM_I18N && typeof window.DSM_I18N.t === 'function') ? window.DSM_I18N.t(s) : s; } catch (_) { return s; }
  }
  function padScore(v) {
    var n = Math.max(0, Math.floor(Number(v) || 0));
    return String(n);
  }
  function clamp(v, a, b) { return v < a ? a : (v > b ? b : v); }
  function mulberry32(a) {
    return function () {
      a |= 0; a = (a + 0x6D2B79F5) | 0;
      var t = Math.imul(a ^ (a >>> 15), 1 | a);
      t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
      return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
    };
  }

  /* ---------------------------------------------------------------------- *
   *  Parser: validates and normalises a lightweight cartridge definition
   * ---------------------------------------------------------------------- */
  function parseCartridge(def) {
    if (!isObj(def)) fail('cartridge must be an object');
    var id = String(def.id || '');
    if (!/^[a-z0-9][a-z0-9-]{1,31}$/.test(id)) fail('bad cartridge id: ' + id);
    var title = String(def.title || '').trim();
    if (!title) fail('[' + id + '] title is required');
    var tickMs = def.tickMs === undefined ? 50 : Number(def.tickMs);
    if (!isFinite(tickMs) || tickMs < 20 || tickMs > 200) fail('[' + id + '] tickMs must be 20..200');
    var controls = Array.isArray(def.controls) ? def.controls.slice() : [];
    if (!controls.length) fail('[' + id + '] controls are required');
    controls.forEach(function (c) {
      if (CONTROLS.indexOf(c) < 0) fail('[' + id + '] unknown control: ' + c);
    });
    if (!isFn(def.render)) fail('[' + id + '] render() is required');
    if (def.step !== undefined && !isFn(def.step)) fail('[' + id + '] step must be a function');
    if (def.init !== undefined && !isFn(def.init)) fail('[' + id + '] init must be a function');
    if (def.ghosts !== undefined && !isFn(def.ghosts)) fail('[' + id + '] ghosts must be a function');
    if (def.vars !== undefined && !isObj(def.vars)) fail('[' + id + '] vars must be an object');
    var vars = {};
    var rawVars = def.vars || {};
    Object.keys(rawVars).forEach(function (k) {
      var v = rawVars[k];
      var t = typeof v;
      if (!(v === null || t === 'number' || t === 'string' || t === 'boolean' || Array.isArray(v) || isObj(v))) {
        fail('[' + id + '] var ' + k + ' must be JSON data');
      }
      try { JSON.stringify(v); } catch (_) { fail('[' + id + '] var ' + k + ' is not JSON-serializable'); }
      vars[k] = clone(v);
    });
    var lcd = Object.assign({ bg: '#aebda6', ink: '#17231b', ghost: 'rgba(23,35,27,0.16)' }, isObj(def.lcd) ? def.lcd : {});
    ['bg', 'ink', 'ghost'].forEach(function (k) {
      if (typeof lcd[k] !== 'string' || !lcd[k]) fail('[' + id + '] lcd.' + k + ' must be a non-empty string');
    });
    var sounds = Array.isArray(def.sounds) ? def.sounds.map(function (s) { return String(s); }) : [];
    var hooks = [];
    if (def.init) hooks.push('init');
    if (def.step) hooks.push('step');
    hooks.push('render');
    if (def.ghosts) hooks.push('ghosts');
    return {
      id: id,
      title: title,
      label: String(def.label || title).toUpperCase(),
      tag: String(def.tag || ''),
      hint: String(def.hint || ''),
      tickMs: tickMs,
      controls: controls,
      vars: vars,
      lcd: { bg: lcd.bg, ink: lcd.ink, ghost: lcd.ghost },
      sounds: sounds,
      init: def.init || null,
      step: def.step || null,
      render: def.render,
      ghosts: def.ghosts || null,
      parsed: {
        hooks: hooks,
        varKeys: Object.keys(vars),
        controls: controls.slice(),
        sounds: sounds.slice(),
        tickMs: tickMs,
        lcdSize: [LCD_W, LCD_H]
      }
    };
  }

  function registerCartridge(def) {
    var cart = parseCartridge(def);
    if (registry.has(cart.id)) fail('duplicate cartridge id: ' + cart.id);
    registry.set(cart.id, cart);
    return cart;
  }
  function getCartridges() { return Array.from(registry.values()); }
  function getCartridge(id) {
    var c = registry.get(id);
    if (!c) fail('unknown cartridge: ' + id);
    return c;
  }

  /* ---------------------------------------------------------------------- *
   *  Frame: vector display list for the 480x280 LCD
   * ---------------------------------------------------------------------- */
  function Frame() { this.ops = []; }
  Frame.prototype.rect = function (x, y, w, h, o) {
    o = o || {};
    this.ops.push({ k: 'rect', x: x, y: y, w: w, h: h, rx: o.rx || 0, stroke: !!o.stroke, lw: o.lw || 2 });
    return this;
  };
  Frame.prototype.rrect = function (x, y, w, h, rx, o) {
    o = Object.assign({}, o || {}); o.rx = rx === undefined ? 6 : rx;
    return this.rect(x, y, w, h, o);
  };
  Frame.prototype.line = function (x1, y1, x2, y2, lw) {
    this.ops.push({ k: 'line', x1: x1, y1: y1, x2: x2, y2: y2, lw: lw || 2 });
    return this;
  };
  Frame.prototype.circle = function (cx, cy, r, o) {
    o = o || {};
    this.ops.push({ k: 'circle', cx: cx, cy: cy, r: r, stroke: !!o.stroke, lw: o.lw || 2 });
    return this;
  };
  Frame.prototype.ellipse = function (cx, cy, rx, ry, o) {
    o = o || {};
    this.ops.push({ k: 'ellipse', cx: cx, cy: cy, rx: rx, ry: ry, stroke: !!o.stroke, lw: o.lw || 2 });
    return this;
  };
  Frame.prototype.poly = function (pts, o) {
    o = o || {};
    this.ops.push({ k: 'poly', pts: pts.map(function (p) { return [p[0], p[1]]; }), close: o.close !== false, stroke: !!o.stroke, lw: o.lw || 2 });
    return this;
  };
  Frame.prototype.text = function (str, x, y, size, o) {
    o = o || {};
    this.ops.push({ k: 'text', str: String(str == null ? '' : str), x: x, y: y, size: size || 12, align: o.align || 'left', weight: o.weight || 700, baseline: o.baseline || 'alphabetic' });
    return this;
  };
  Frame.prototype.digits = function (value, x, y, count, size, o) {
    o = o || {};
    var str = String(value == null ? '' : value).replace(/[^0-9]/g, '');
    var n = Math.max(1, count || 1);
    while (str.length < n) str = '0' + str;
    if (str.length > n) str = str.slice(-n);
    this.ops.push({ k: 'digits', value: str, x: x, y: y, count: n, size: size || 20, align: o.align || 'left' });
    return this;
  };

  /* ---------------------------------------------------------------------- *
   *  Game: deterministic tiny rule runner
   * ---------------------------------------------------------------------- */
  function Game(cart, opts) {
    this.cart = cart;
    this.opts = opts || {};
    this.seed = (this.opts.seed === undefined ? 0x1a2b3c4d : (Number(this.opts.seed) >>> 0)) || 1;
    this.rand = mulberry32(this.seed);
    this.events = [];
    this.lastError = null;
    this.reset();
  }
  Game.prototype.reset = function () {
    this.vars = clone(this.cart.vars);
    this.mode = 'idle';
    this.paused = false;
    this.ticks = 0;
    this.acc = 0;
    this.input = { left: false, right: false, up: false, down: false, action: false };
    this.pressed = {};
    this.events = [];
  };
  Game.prototype.start = function () {
    this.reset();
    this.mode = 'playing';
    if (this.cart.init) {
      try { this.cart.init(this); } catch (err) { this.lastError = String(err && err.message || err); }
    }
    this.sfx('start');
    return this;
  };
  Game.prototype.restart = function () { return this.start(); };
  // 0.2.11: the screen opens with the game paused and initialized (HUD/vars
  // visible behind the PAUSE bubble) so the audio engine can prepare the
  // instruments/score/effects before the first tick. No 'start' sound is
  // emitted here; togglePause() emits it on the first resume.
  Game.prototype.startPaused = function () {
    this.reset();
    this.mode = 'playing';
    if (this.cart.init) {
      try { this.cart.init(this); } catch (err) { this.lastError = String(err && err.message || err); }
    }
    this.paused = true;
    return this;
  };
  Game.prototype.setPaused = function (paused) {
    if (this.mode !== 'playing') return;
    this.paused = !!paused;
  };
  Game.prototype.press = function (control, down) {
    if (CONTROLS.indexOf(control) < 0) return;
    down = !!down;
    if (down && !this.input[control]) this.pressed[control] = true;
    this.input[control] = down;
  };
  Game.prototype.releaseAll = function () {
    var self = this;
    CONTROLS.forEach(function (c) { self.input[c] = false; });
  };
  Game.prototype.sfx = function (name) {
    if (!name) return;
    var ev = { tick: this.ticks, name: String(name) };
    this.events.push(ev);
    if (this.events.length > 64) this.events.shift();
    if (this.opts.onSound) { try { this.opts.onSound(ev, this); } catch (_) { /* sound sink must never break the game */ } }
  };
  Game.prototype.end = function () {
    if (this.mode === 'over') return;
    this.mode = 'over';
    this.paused = false;
    this.sfx('over');
    if (this.opts.onOver) { try { this.opts.onOver(this); } catch (_) { /* ignore UI errors */ } }
  };
  Game.prototype.stepOnce = function () {
    if (this.mode !== 'playing' || this.paused) return;
    if (this.cart.step) {
      try { this.cart.step(this, this.cart.tickMs); } catch (err) {
        this.lastError = String(err && err.message || err);
        this.end();
      }
    }
    this.ticks += 1;
    this.pressed = {};
  };
  Game.prototype.advance = function (ms) {
    if (this.mode !== 'playing' || this.paused) { this.acc = 0; return; }
    var dt = Math.max(0, Math.min(250, Number(ms) || 0));
    this.acc += dt;
    var steps = 0;
    while (this.acc >= this.cart.tickMs && steps < 10) {
      this.stepOnce();
      this.acc -= this.cart.tickMs;
      steps += 1;
      if (this.mode !== 'playing') break;
    }
    if (this.acc > this.cart.tickMs * 2) this.acc = 0;
  };
  Game.prototype.snapshot = function () {
    return {
      id: this.cart.id,
      mode: this.mode,
      paused: !!this.paused,
      ticks: this.ticks,
      vars: clone(this.vars),
      input: Object.assign({}, this.input),
      events: this.events.slice(-8).map(function (e) { return e.name; }),
      lastError: this.lastError
    };
  };
  Game.prototype.renderOps = function () {
    var f = new Frame();
    var ghostCount = 0;
    try {
      if (this.cart.ghosts) {
        this.cart.ghosts(f, this);
        ghostCount = f.ops.length;
      }
      this.cart.render(f, this);
      return { ops: f.ops, ghostCount: ghostCount };
    } catch (err) {
      this.lastError = String(err && err.message || err);
      return { ops: [], ghostCount: 0, error: this.lastError };
    }
  };

  /* ---------------------------------------------------------------------- *
   *  Canvas renderer: LCD display list + retro handheld shell
   * ---------------------------------------------------------------------- */
  var CANVAS_W = 760, CANVAS_H = 480;
  var LCD_X = 140, LCD_Y = 62;

  function rr(ctx, x, y, w, h, r) {
    var rad = Math.min(r || 0, Math.abs(w) / 2, Math.abs(h) / 2);
    ctx.beginPath();
    ctx.moveTo(x + rad, y);
    ctx.lineTo(x + w - rad, y);
    ctx.quadraticCurveTo(x + w, y, x + w, y + rad);
    ctx.lineTo(x + w, y + h - rad);
    ctx.quadraticCurveTo(x + w, y + h, x + w - rad, y + h);
    ctx.lineTo(x + rad, y + h);
    ctx.quadraticCurveTo(x, y + h, x, y + h - rad);
    ctx.lineTo(x, y + rad);
    ctx.quadraticCurveTo(x, y, x + rad, y);
    ctx.closePath();
  }

  function drawSegDigit(ctx, ch, x, y, size) {
    var w = Math.round(size * 0.58);
    var t = Math.max(2, Math.round(size * 0.13));
    var g = Math.max(1, Math.round(size * 0.045));
    var h = size;
    var hw = w - t - 2 * g;
    var vh = Math.round(h / 2) - t - g;
    var segs = {
      '0': 'abcdef', '1': 'bc', '2': 'abdeg', '3': 'abcdg', '4': 'bcfg', '5': 'acdfg',
      '6': 'acdefg', '7': 'abc', '8': 'abcdefg', '9': 'abcdfg', '8x': 'abcdefg', '-': 'g', ' ': ''
    };
    var on = segs[ch] !== undefined ? segs[ch] : 'abcdefg';
    function bar(bx, by, bw, bh) { rr(ctx, bx, by, bw, bh, Math.max(1, Math.round(Math.min(bw, bh) / 2))); ctx.fill(); }
    if (on.indexOf('a') >= 0) bar(x + t / 2 + g, y, hw, t);
    if (on.indexOf('g') >= 0) bar(x + t / 2 + g, y + h / 2 - t / 2, hw, t);
    if (on.indexOf('d') >= 0) bar(x + t / 2 + g, y + h - t, hw, t);
    if (on.indexOf('f') >= 0) bar(x, y + t / 2 + g, t, vh);
    if (on.indexOf('b') >= 0) bar(x + w - t, y + t / 2 + g, t, vh);
    if (on.indexOf('e') >= 0) bar(x, y + h / 2 + g / 2, t, vh);
    if (on.indexOf('c') >= 0) bar(x + w - t, y + h / 2 + g / 2, t, vh);
  }

  function drawOps(ctx, ops, start, end, color) {
    ctx.save();
    ctx.fillStyle = color;
    ctx.strokeStyle = color;
    ctx.lineJoin = 'round';
    ctx.lineCap = 'round';
    for (var i = start || 0; i < (end === undefined ? ops.length : end); i++) {
      var op = ops[i];
      if (!op) continue;
      switch (op.k) {
        case 'rect':
          if (op.rx > 0) rr(ctx, op.x, op.y, op.w, op.h, op.rx); else { ctx.beginPath(); ctx.rect(op.x, op.y, op.w, op.h); }
          if (op.stroke) { ctx.lineWidth = op.lw; ctx.stroke(); } else ctx.fill();
          break;
        case 'line':
          ctx.lineWidth = op.lw; ctx.beginPath(); ctx.moveTo(op.x1, op.y1); ctx.lineTo(op.x2, op.y2); ctx.stroke();
          break;
        case 'circle':
          ctx.lineWidth = op.lw; ctx.beginPath(); ctx.arc(op.cx, op.cy, Math.max(0, op.r), 0, Math.PI * 2);
          if (op.stroke) ctx.stroke(); else ctx.fill();
          break;
        case 'ellipse':
          ctx.lineWidth = op.lw; ctx.beginPath(); ctx.ellipse(op.cx, op.cy, Math.max(0, op.rx), Math.max(0, op.ry), 0, 0, Math.PI * 2);
          if (op.stroke) ctx.stroke(); else ctx.fill();
          break;
        case 'poly':
          ctx.lineWidth = op.lw; ctx.beginPath();
          if (op.pts && op.pts.length) {
            ctx.moveTo(op.pts[0][0], op.pts[0][1]);
            for (var j = 1; j < op.pts.length; j++) ctx.lineTo(op.pts[j][0], op.pts[j][1]);
            if (op.close) ctx.closePath();
            if (op.stroke) ctx.stroke(); else ctx.fill();
          }
          break;
        case 'text':
          ctx.font = op.weight + ' ' + op.size + 'px "Segoe UI", Arial, sans-serif';
          ctx.textAlign = op.align; ctx.textBaseline = op.baseline;
          ctx.fillText(op.str, op.x, op.y);
          break;
        case 'digits':
          var size = op.size || 20;
          var dw = Math.round(size * 0.58);
          var gap = Math.max(2, Math.round(size * 0.16));
          var total = op.count * dw + (op.count - 1) * gap;
          var sx = op.align === 'right' ? op.x - total : op.x;
          for (var d = 0; d < op.count; d++) {
            drawSegDigit(ctx, op.value.charAt(d) || ' ', sx + d * (dw + gap), op.y, size);
          }
          break;
      }
    }
    ctx.restore();
  }

  // The overlay bubble is drawn inside the already-translated LCD context
  // (ctx.translate(LCD_X, LCD_Y) in drawDevice), so its coordinates must be
  // LCD-local. Previously LCD_X/LCD_Y were added a second time, which pushed
  // the result bubble ("THE END") to the bottom-right outside the LCD.
  function overlayRect() {
    return { x: 70, y: 78, w: LCD_W - 140, h: 124 };
  }
  function drawOverlay(ctx, cart, title, sub, sub2) {
    var r = overlayRect(), x = r.x, y = r.y, w = r.w, h = r.h;
    var cx = x + w / 2;
    ctx.save();
    ctx.globalAlpha = 0.94;
    ctx.fillStyle = cart.lcd.bg;
    rr(ctx, x, y, w, h, 10); ctx.fill();
    ctx.globalAlpha = 1;
    ctx.strokeStyle = cart.lcd.ink; ctx.lineWidth = 3;
    rr(ctx, x, y, w, h, 10); ctx.stroke();
    ctx.strokeStyle = cart.lcd.ink; ctx.lineWidth = 1; ctx.globalAlpha = 0.45;
    rr(ctx, x + 5, y + 5, w - 10, h - 10, 7); ctx.stroke();
    ctx.globalAlpha = 1;
    ctx.fillStyle = cart.lcd.ink; ctx.textAlign = 'center'; ctx.textBaseline = 'middle';
    ctx.font = '800 17px "Segoe UI", Arial, sans-serif';
    ctx.fillText(title, cx, y + 30);
    if (sub) {
      ctx.font = '700 14px "Segoe UI", Arial, sans-serif';
      ctx.fillText(sub, cx, y + 62);
    }
    if (sub2) {
      ctx.font = '600 10.5px "Segoe UI", Arial, sans-serif';
      ctx.fillText(sub2, cx, y + 96);
    }
    ctx.restore();
  }

  function drawDevice(ctx, cart, game, rendered) {
    ctx.clearRect(0, 0, CANVAS_W, CANVAS_H);
    // Body: silver plastic handheld shell.
    var body = ctx.createLinearGradient(0, 0, 0, CANVAS_H);
    body.addColorStop(0, '#f3f2ee'); body.addColorStop(0.55, '#d9dadd'); body.addColorStop(1, '#b9bdc4');
    ctx.fillStyle = body; rr(ctx, 8, 8, CANVAS_W - 16, CANVAS_H - 16, 28); ctx.fill();
    ctx.strokeStyle = '#8b929c'; ctx.lineWidth = 2; rr(ctx, 8, 8, CANVAS_W - 16, CANVAS_H - 16, 28); ctx.stroke();
    ctx.fillStyle = 'rgba(255,255,255,0.45)'; rr(ctx, 20, 14, CANVAS_W - 40, 10, 5); ctx.fill();

    // Header: brand + cartridge tag.
    ctx.fillStyle = '#3d444e'; ctx.textBaseline = 'alphabetic'; ctx.textAlign = 'left';
    ctx.font = '800 15px "Segoe UI", Arial, sans-serif';
    ctx.fillText(uiTr('ЭЛЕКТРОНИКА'), 40, 34);
    ctx.font = '600 10px "Segoe UI", Arial, sans-serif';
    ctx.fillStyle = '#69717c';
    ctx.fillText(uiT('СССР · LCD GAME', 'USSR · LCD GAME'), 40, 47);
    if (cart.tag) {
      ctx.textAlign = 'right'; ctx.font = '700 11px "Segoe UI", Arial, sans-serif'; ctx.fillStyle = '#5d6672';
      ctx.fillText(uiTr(cart.tag), CANVAS_W - 40, 34);
    }

    // Screen bezel.
    var bezel = ctx.createLinearGradient(0, 44, 0, 380);
    bezel.addColorStop(0, '#3a3f47'); bezel.addColorStop(1, '#1d2127');
    ctx.fillStyle = bezel; rr(ctx, 118, 44, 524, 336, 22); ctx.fill();
    ctx.strokeStyle = '#11151a'; ctx.lineWidth = 2; rr(ctx, 118, 44, 524, 336, 22); ctx.stroke();

    // LCD panel.
    ctx.save();
    rr(ctx, LCD_X, LCD_Y, LCD_W, LCD_H, 6); ctx.clip();
    ctx.fillStyle = cart.lcd.bg; ctx.fillRect(LCD_X, LCD_Y, LCD_W, LCD_H);
    var sheen = ctx.createLinearGradient(LCD_X, LCD_Y, LCD_X + LCD_W, LCD_Y + LCD_H);
    sheen.addColorStop(0, 'rgba(255,255,255,0.20)'); sheen.addColorStop(0.45, 'rgba(255,255,255,0.02)'); sheen.addColorStop(1, 'rgba(0,0,0,0.06)');
    ctx.fillStyle = sheen; ctx.fillRect(LCD_X, LCD_Y, LCD_W, LCD_H);
    ctx.translate(LCD_X, LCD_Y);
    var ops = rendered.ops || [];
    if (rendered.ghostCount > 0) drawOps(ctx, ops, 0, rendered.ghostCount, cart.lcd.ghost);
    drawOps(ctx, ops, rendered.ghostCount, ops.length, cart.lcd.ink);
    // Subtle LCD segment/pixel grid for a more authentic handheld look.
    ctx.save();
    ctx.strokeStyle = 'rgba(10,22,16,0.055)'; ctx.lineWidth = 1;
    for (var gx = 0; gx <= LCD_W; gx += 4) { ctx.beginPath(); ctx.moveTo(gx + 0.5, 0); ctx.lineTo(gx + 0.5, LCD_H); ctx.stroke(); }
    for (var gy = 0; gy <= LCD_H; gy += 4) { ctx.beginPath(); ctx.moveTo(0, gy + 0.5); ctx.lineTo(LCD_W, gy + 0.5); ctx.stroke(); }
    ctx.restore();
    if (rendered.error) {
      ctx.fillStyle = cart.lcd.ink; ctx.font = '700 12px "Segoe UI", Arial, sans-serif'; ctx.textAlign = 'left';
      ctx.fillText(uiT('Ошибка картриджа: ', 'Cartridge error: ') + rendered.error, 12, 272);
    }
    if (game.mode === 'over') {
      drawOverlay(ctx, cart,
        uiT('THE END · ИГРА ОКОНЧЕНА', 'THE END · GAME OVER'),
        uiT('СЧЁТ: ', 'SCORE: ') + padScore(game.vars.score),
        uiT('× / ENTER / SPACE — ЗАНОВО · L1/R1 — ДРУГАЯ ИГРА', '× / ENTER / SPACE — RESTART · L1/R1 — ANOTHER GAME'));
    } else if (game.paused) {
      drawOverlay(ctx, cart,
        uiT('ПАУЗА', 'PAUSE'),
        uiT('× / ENTER / SPACE / OPTIONS — ПРОДОЛЖИТЬ', '× / ENTER / SPACE / OPTIONS — RESUME'),
        uiT('L1 / R1 — ДРУГАЯ ИГРА', 'L1 / R1 — ANOTHER GAME'));
    }
    ctx.restore();
    ctx.strokeStyle = '#0e1217'; ctx.lineWidth = 3; rr(ctx, LCD_X - 1, LCD_Y - 1, LCD_W + 2, LCD_H + 2, 6); ctx.stroke();
    ctx.strokeStyle = 'rgba(255,255,255,0.28)'; ctx.lineWidth = 1; rr(ctx, LCD_X + 1, LCD_Y + 1, LCD_W - 2, LCD_H - 2, 5); ctx.stroke();

    // Nameplate under the screen.
    ctx.fillStyle = '#e5e6e8'; ctx.strokeStyle = '#8e949c'; ctx.lineWidth = 1.5;
    rr(ctx, 170, 368, 420, 26, 6); ctx.fill(); ctx.stroke();
    ctx.fillStyle = '#272c33'; ctx.font = '800 13px "Segoe UI", Arial, sans-serif'; ctx.textAlign = 'center'; ctx.textBaseline = 'middle';
    ctx.fillText(uiTr(cart.label), 380, 382);

    // Decorative red buttons (the real controls are HTML buttons / keyboard below).
    function redButton(cx, cy, label) {
      var grad = ctx.createRadialGradient(cx - 5, cy - 6, 2, cx, cy, 18);
      grad.addColorStop(0, '#ff7a70'); grad.addColorStop(0.5, '#d8372e'); grad.addColorStop(1, '#8f1d18');
      ctx.fillStyle = grad; ctx.beginPath(); ctx.arc(cx, cy, 17, 0, Math.PI * 2); ctx.fill();
      ctx.strokeStyle = '#6b1511'; ctx.lineWidth = 2; ctx.stroke();
      ctx.fillStyle = '#fff5f2'; ctx.font = '800 11px "Segoe UI", Arial, sans-serif'; ctx.textAlign = 'center'; ctx.textBaseline = 'middle';
      ctx.fillText(label, cx, cy + 0.5);
    }
    redButton(72, 392, '◀'); redButton(72, 438, '▶');
    redButton(688, 392, '↻'); redButton(688, 438, '▶');
    ctx.fillStyle = '#6f7782'; ctx.font = '700 9px "Segoe UI", Arial, sans-serif'; ctx.textAlign = 'left'; ctx.textBaseline = 'alphabetic';
    ctx.fillText(uiT('УПРАВЛЕНИЕ', 'CONTROLS'), 104, 418); ctx.fillText(uiT('СТАРТ / СБРОС', 'START / RESET'), 590, 418);
    ctx.fillStyle = '#5f6873'; ctx.font = '600 10px "Segoe UI", Arial, sans-serif'; ctx.textAlign = 'center';
    ctx.fillText(uiT('Оригинальная LCD-интерпретация · Just4Sense', 'Original LCD interpretation · Just4Sense'), 380, 470);
  }

  /* ---------------------------------------------------------------------- *
   *  Interactive screen controller (UI + game loop + keyboard/pointer)
   * ---------------------------------------------------------------------- */
  var ui = null;
  var hostBridge = null;

  function loadBests() {
    try {
      var raw = window.localStorage.getItem(BEST_KEY);
      var obj = raw ? JSON.parse(raw) : {};
      return isObj(obj) ? obj : {};
    } catch (_) { return {}; }
  }
  function storeBests(bests) {
    try { window.localStorage.setItem(BEST_KEY, JSON.stringify(bests || {})); } catch (_) { /* private mode */ }
  }
  function getBest(id) { return ui && ui.bests ? (Number(ui.bests[id]) || 0) : 0; }
  function noteBest(id, score) {
    if (!ui) return;
    var n = Math.max(0, Math.floor(Number(score) || 0));
    if (n > getBest(id)) { ui.bests[id] = n; storeBests(ui.bests); }
  }

  function modeLabel(game) {
    if (!game) return '—';
    if (game.mode === 'over') return 'Игра окончена';
    if (game.paused) return 'Пауза';
    if (game.mode === 'playing') return 'Идёт игра';
    return 'Готово';
  }

  function parsedHtml(cart) {
    var p = cart.parsed;
    function row(k, v) { return '<div class="el-kv"><span>' + esc(k) + '</span><b>' + esc(v) + '</b></div>'; }
    return row('id', cart.id) + row('title', cart.title) + row('tickMs', String(p.tickMs) + ' мс') +
      row('controls', p.controls.join(', ')) + row('hooks', p.hooks.join(', ')) +
      row('vars', p.varKeys.join(', ')) + row('sounds', p.sounds.length ? p.sounds.join(', ') : '—') +
      row('lcd', p.lcdSize[0] + '×' + p.lcdSize[1]) + '<p class="hint el-parse-ok">Парсер: OK · картридж нормализован</p>';
  }

  function buildUi(host) {
    host.innerHTML =
      '<div class="el-wrap">' +
        '<div class="card el-stage-card">' +
          '<div class="el-canvas-holder"><canvas id="el-canvas" class="el-canvas" width="760" height="480" role="img" aria-label="Электроника СССР — LCD-экран"></canvas></div>' +
          '<div class="el-pad-legend" aria-label="Управление с геймпада (общий ввод приложения)">' +
            '<span class="el-pad-chip"><b>D-pad / левый стик ←/→</b> движение</span>' +
            '<span class="el-pad-chip"><b>× (Cross / A)</b> старт · заново · действие</span>' +
            '<span class="el-pad-chip"><b>Options (≡ / Start)</b> пауза</span>' +
            '<span class="el-pad-chip"><b>L1 / R1</b> сменить игру</span>' +
          '</div>' +
          '<div class="el-pad-status" id="el-pad-status" role="status" aria-live="polite"></div>' +
          '<div class="el-pad" role="group" aria-label="Управление игрой">' +
            '<button type="button" class="btn btn-soft el-pad-btn" data-el-ctrl="left" aria-label="Влево">◀ Влево</button>' +
            '<button type="button" class="btn btn-soft el-pad-btn" data-el-ctrl="right" aria-label="Вправо">Вправо ▶</button>' +
            '<button type="button" class="btn btn-primary el-pad-btn" data-el-action="restart">Заново</button>' +
            '<button type="button" class="btn btn-ghost el-pad-btn" data-el-action="pause">Пауза</button>' +
          '</div>' +
          '<p class="el-status hint" id="el-status" role="status" aria-live="polite"></p>' +
        '</div>' +
        '<aside class="el-side">' +
          '<section class="card el-games-card">' +
            '<div class="eyebrow">Электроника СССР</div>' +
            '<h2 class="card-title">Картриджи</h2>' +
            '<p class="card-desc">Оригинальные LCD-интерпретации советской «Электроники»: векторные сегменты, 20 тиков в секунду, без сети.</p>' +
            '<div class="el-games" id="el-games" role="group" aria-label="Игровые картриджи"></div>' +
          '</section>' +
          '<section class="card el-audio-card" id="el-audio-card">' +
            '<div class="eyebrow">dsm-audio · партитура и эффекты</div>' +
            '<h2 class="card-title">Звук игры</h2>' +
            '<p class="card-desc" id="el-audio-status" role="status" aria-live="polite">Движок готовит инструменты, партитуру и эффекты…</p>' +
            '<div class="el-audio-pick">' +
              '<div class="el-audio-field el-audio-field-theme">' +
                '<label class="el-mini-label" for="el-audio-theme">' + esc(uiT('Тема', 'Theme')) + '</label>' +
                '<select id="el-audio-theme" class="el-select" data-el-audio-pick="theme">' +
                  '<option value="">' + esc(uiT('Авто (для игры)', 'Auto (per game)')) + '</option>' +
                  '<option value="song-racer">' + esc(uiT('Неоновый рейсер · Synthwave', 'Neon Racer · Synthwave')) + '</option>' +
                  '<option value="song-toon">' + esc(uiT('Погоня в мультике · Toon-Polka', 'Toon Chase · Cartoon Polka')) + '</option>' +
                  '<option value="song-kitchen">' + esc(uiT('Фанк-кухня · Disco-Funk', 'Funky Kitchen · Disco-Funk')) + '</option>' +
                  '<option value="song-ocean">' + esc(uiT('Шёпот океана · Cinematic Ambient', 'Ocean Whisper · Cinematic Ambient')) + '</option>' +
                  '<option value="tokyo-drift">' + esc(uiT('Токийский дрифт · ремикс', 'Tokyo Drift · rework')) + '</option>' +
                  '<option value="variant-1">' + esc(uiT('Вариант 1', 'Variant 1')) + '</option>' +
                  '<option value="variant-2">' + esc(uiT('Вариант 2', 'Variant 2')) + '</option>' +
                  '<option value="variant-3">' + esc(uiT('Вариант 3', 'Variant 3')) + '</option>' +
                  '<option value="variant-4">' + esc(uiT('Вариант 4', 'Variant 4')) + '</option>' +
                  '<option value="variant-5">' + esc(uiT('Вариант 5', 'Variant 5')) + '</option>' +
                  '<option value="master-epic">' + esc(uiT('Мастер-оркестр · Эпический', 'Master Orchestra · Epic')) + '</option>' +
                  '<option value="master-hybrid">' + esc(uiT('Мастер-оркестр · Гибридный', 'Master Orchestra · Hybrid')) + '</option>' +
                  '<option value="master-chamber">' + esc(uiT('Мастер-оркестр · Камерный', 'Master Orchestra · Chamber')) + '</option>' +
                  '<option value="master-arcade">' + esc(uiT('Мастер-оркестр · Аркадный', 'Master Orchestra · Arcade')) + '</option>' +
                  '<option value="learned-endfield">' + esc(uiT('Выучено: Endfield (32 бит)', 'Learned: Endfield (32-bit)')) + '</option>' +
                  '<option value="learned-shirabe">' + esc(uiT('Выучено: Shirabe (16 бит)', 'Learned: Shirabe (16-bit)')) + '</option>' +
                  '<option value="learned-winter">' + esc(uiT('Выучено: Winter (8 бит)', 'Learned: Winter (8-bit)')) + '</option>' +
                  '<option value="learned-threelaps">' + esc(uiT('Выучено: Three Laps (32 бит)', 'Learned: Three Laps (32-bit)')) + '</option>' +
                  '<option value="learned-renegade">' + esc(uiT('Выучено: Renegade (16 бит)', 'Learned: Renegade (16-bit)')) + '</option>' +
                  '<option value="learned-radcat">' + esc(uiT('Выучено: Rad Cat (8 бит)', 'Learned: Rad Cat (8-bit)')) + '</option>' +
                  '<option value="learned-interstellar">' + esc(uiT('Выучено: Interstellar (32 бит)', 'Learned: Interstellar (32-bit)')) + '</option>' +
                  '<option value="learned-theline">' + esc(uiT('Выучено: The Line (16 бит)', 'Learned: The Line (16-bit)')) + '</option>' +
                  '<option value="learned-popstars">' + esc(uiT('Выучено: POP/STARS (16 бит)', 'Learned: POP/STARS (16-bit)')) + '</option>' +
                  '<option value="learned-knowmyname">' + esc(uiT('Выучено: Know My Name (32 бит)', 'Learned: Know My Name (32-bit)')) + '</option>' +
                  '<option value="learned-firestarter">' + esc(uiT('Выучено: Firestarter (8 бит)', 'Learned: Firestarter (8-bit)')) + '</option>' +
                '</select>' +
              '</div>' +
              '<div class="el-audio-field">' +
                '<label class="el-mini-label" for="el-audio-conductor">' + esc(uiT('Темп', 'Tempo')) + '</label>' +
                '<select id="el-audio-conductor" class="el-select" data-el-audio-pick="conductor">' +
                  '<option value="">' + esc(uiT('По стилю', 'By style')) + '</option>' +
                  '<option value="hold">' + esc(uiT('Держать темп', 'Hold tempo')) + '</option>' +
                  '<option value="build">' + esc(uiT('Нагнетать', 'Build up')) + '</option>' +
                  '<option value="slowdown">' + esc(uiT('Сбавлять темп', 'Slow down')) + '</option>' +
                  '<option value="suspense">' + esc(uiT('Держать в напряжении', 'Hold in suspense')) + '</option>' +
                  '<option value="maneuver">' + esc(uiT('Лавировать', 'Manoeuvre')) + '</option>' +
                  '<option value="master-arc">' + esc(uiT('Мастер-дуга', 'Master arc')) + '</option>' +
                '</select>' +
              '</div>' +
              '<div class="el-audio-field">' +
                '<label class="el-mini-label" for="el-audio-bit">' + esc(uiT('Битность', 'Bit depth')) + '</label>' +
                '<select id="el-audio-bit" class="el-select" data-el-audio-pick="bit">' +
                  '<option value="">' + esc(uiT('Авто', 'Auto')) + '</option>' +
                  '<option value="8">' + esc(uiT('8 бит · NES/APU', '8-bit · NES/APU')) + '</option>' +
                  '<option value="16">' + esc(uiT('16 бит · консоль', '16-bit · console')) + '</option>' +
                  '<option value="32">' + esc(uiT('32 бит · оркестр', '32-bit · orchestra')) + '</option>' +
                '</select>' +
              '</div>' +
            '</div>' +
            '<div id="el-audio-plan" class="el-audio-plan"></div>' +
            '<div class="el-audio-actions" role="group" aria-label="Звук игры">' +
              '<button type="button" class="btn btn-soft btn-sm" data-el-audio="theme">Послушать тему</button>' +
              '<button type="button" class="btn btn-soft btn-sm" data-el-audio="preview">Тема + эффекты</button>' +
              '<button type="button" class="btn btn-ghost btn-sm" data-el-audio="wav">WAV</button>' +
              '<button type="button" class="btn btn-ghost btn-sm" data-el-audio="flac">FLAC</button>' +
            '</div>' +
            '<p class="hint el-audio-msg" id="el-audio-msg" role="status" aria-live="polite"></p>' +
          '</section>' +
          '<section class="card el-info-card" id="el-info"></section>' +
          '<details class="card el-code-card" id="el-code-card">' +
            '<summary>Парсер картриджа и состояние</summary>' +
            '<div id="el-parsed" class="el-parsed"></div>' +
            '<div class="el-sound-row"><span class="el-mini-label">Звуковые события</span><span id="el-sound" class="el-sound">—</span></div>' +
            '<pre id="el-state" class="el-state" aria-label="Состояние игры"></pre>' +
          '</details>' +
        '</aside>' +
      '</div>';
  }

  function bindUi(host) {
    var cards = host.querySelector('#el-games');
    if (cards) {
      cards.addEventListener('click', function (e) {
        var b = e.target.closest('[data-el-game]');
        if (b && ui) selectCartridge(b.dataset.elGame);
      });
    }
    host.addEventListener('click', function (e) {
      if (!ui) return;
      var audioAct = e.target.closest('[data-el-audio]');
      if (audioAct) { onAudioAction(audioAct.dataset.elAudio); return; }
      var act = e.target.closest('[data-el-action]');
      if (!act) return;
      if (act.dataset.elAction === 'restart') restartGame();
      else if (act.dataset.elAction === 'pause') togglePause();
    });
    host.addEventListener('change', function (e) {
      if (!ui) return;
      var pick = e.target && e.target.closest ? e.target.closest('[data-el-audio-pick]') : null;
      if (!pick) return;
      if (pick.dataset.elAudioPick === 'theme') ui.audio.themeChoice = pick.value || '';
      else if (pick.dataset.elAudioPick === 'conductor') ui.audio.conductorChoice = pick.value || '';
      else if (pick.dataset.elAudioPick === 'bit') ui.audio.bitChoice = pick.value || '';
      if (ui.game) prepareGameAudio(ui.game.cart);
    });
    host.addEventListener('pointerdown', function (e) {
      if (!ui || !ui.game) return;
      var c = e.target.closest('[data-el-ctrl]');
      if (!c) return;
      e.preventDefault();
      ui.game.press(c.dataset.elCtrl, true);
      try { c.setPointerCapture(e.pointerId); } catch (_) { /* ignore */ }
    });
    function releasePointer(e) {
      if (!ui || !ui.game) return;
      var c = e.target.closest && e.target.closest('[data-el-ctrl]');
      if (c) ui.game.press(c.dataset.elCtrl, false);
      if (e.pointerId !== undefined) {
        var all = host.querySelectorAll('[data-el-ctrl]');
        for (var i = 0; i < all.length; i++) {
          try { if (all[i].hasPointerCapture && all[i].hasPointerCapture(e.pointerId)) ui.game.press(all[i].dataset.elCtrl, false); } catch (_) { /* ignore */ }
        }
      }
    }
    host.addEventListener('pointerup', releasePointer);
    host.addEventListener('pointercancel', releasePointer);
    host.addEventListener('pointerleave', releasePointer, true);

    window.addEventListener('keydown', onKeyDown);
    window.addEventListener('keyup', onKeyUp);
    window.addEventListener('blur', function () { if (ui && ui.game) ui.game.releaseAll(); });
  }

  function keyControl(e) {
    switch (e.code || e.key) {
      case 'ArrowLeft': case 'KeyA': case 'a': case 'A': case 'ф': case 'Ф': return 'left';
      case 'ArrowRight': case 'KeyD': case 'd': case 'D': case 'в': case 'В': return 'right';
      case 'ArrowUp': case 'KeyW': case 'w': case 'W': case 'ц': case 'Ц': return 'up';
      case 'ArrowDown': case 'KeyS': case 's': case 'S': case 'ы': case 'Ы': return 'down';
      case 'Space': case 'Enter': case 'NumpadEnter': return 'action';
      default: return '';
    }
  }
  function isTypingTarget(t) {
    if (!t || !t.tagName) return false;
    var tag = t.tagName.toLowerCase();
    return tag === 'input' || tag === 'textarea' || tag === 'select' || t.isContentEditable;
  }
  function onKeyDown(e) {
    if (!ui || !ui.active || !ui.game) return;
    if (isTypingTarget(e.target)) return;
    var c = keyControl(e);
    if (!c) return;
    if (e.ctrlKey || e.altKey || e.metaKey) return;
    if (c === 'action') {
      e.preventDefault();
      if (ui.game.mode === 'over') { restartGame(); return; }
      if (ui.game.paused) { togglePause(); return; }
      if (e.repeat) return;
      if (ui.game.cart.controls.indexOf('action') >= 0) ui.game.press('action', true);
      return;
    }
    if (ui.game.cart.controls.indexOf(c) >= 0) {
      e.preventDefault();
      ui.game.press(c, true);
    }
  }
  function onKeyUp(e) {
    if (!ui || !ui.active || !ui.game) return;
    var c = keyControl(e);
    if (!c) return;
    if (c === 'action') { if (ui.game.cart.controls.indexOf('action') >= 0) ui.game.press('action', false); return; }
    if (ui.game.cart.controls.indexOf(c) >= 0) { e.preventDefault(); ui.game.press(c, false); }
  }

  /* ---- Gamepad input via the host's existing live-input stream (RC9.5) ----
   * app.js calls Electronika.setPad(state.live, connected) from applyLiveData
   * (the same /api/stream snapshot that drives the gamepad diagram). There is
   * no browser Gamepad API and no separate controller polling in JS.
   * Mapping: D-pad / left stick ←→↑↓, × (Cross / Xbox A) = action / start /
   * restart / resume, Options (≡ / Start) = pause/resume, L1/R1 = previous/next
   * cartridge. While this screen is active the host also mutes built-in
   * profile/system bindings (POST /api/electronika/active), so those buttons
   * do not trigger browser shortcuts. */
  var PAD_AXIS_DZ = 34;
  function padStateFromLive(live) {
    live = (live && typeof live === 'object') ? live : {};
    var pressed = Array.isArray(live.pressed) ? live.pressed : [];
    function has(n) { return pressed.indexOf(n) >= 0; }
    var lx = (typeof live.lx === 'number' && isFinite(live.lx)) ? live.lx : 128;
    var ly = (typeof live.ly === 'number' && isFinite(live.ly)) ? live.ly : 128;
    return {
      left: has('dpad_left') || lx <= 128 - PAD_AXIS_DZ,
      right: has('dpad_right') || lx >= 128 + PAD_AXIS_DZ,
      up: has('dpad_up') || ly <= 128 - PAD_AXIS_DZ,
      down: has('dpad_down') || ly >= 128 + PAD_AXIS_DZ,
      action: has('cross'),
      pause: has('options'),
      prevGame: has('l1'),
      nextGame: has('r1')
    };
  }
  function emptyPadEdges() {
    return { action: false, pause: false, prevGame: false, nextGame: false };
  }
  function releasePadControls() {
    if (!ui) return;
    if (ui.game) {
      if (ui.padDown) {
        ['left', 'right', 'up', 'down'].forEach(function (k) {
          if (ui.padDown[k]) { try { ui.game.press(k, false); } catch (_) { /* ignore */ } }
        });
      }
      if (ui.padPrev && ui.padPrev.action && ui.game.cart.controls.indexOf('action') >= 0) {
        try { ui.game.press('action', false); } catch (_) { /* ignore */ }
      }
    }
    ui.padDown = { left: false, right: false, up: false, down: false };
    ui.padPrev = emptyPadEdges();
  }
  function cycleCartridge(dir) {
    if (!ui || !ui.carts || ui.carts.length < 2) return;
    var idx = -1;
    for (var i = 0; i < ui.carts.length; i++) if (ui.carts[i].id === ui.currentId) { idx = i; break; }
    if (idx < 0) idx = 0;
    var next = (idx + dir + ui.carts.length) % ui.carts.length;
    releasePadControls();
    selectCartridge(ui.carts[next].id);
  }
  function applyPadInput(st) {
    if (!ui || !ui.active || !ui.game) return;
    var g = ui.game, cart = g.cart;
    var dirs = ['left', 'right', 'up', 'down'];
    for (var i = 0; i < dirs.length; i++) {
      var d = dirs[i];
      var want = !!(st[d] && cart.controls.indexOf(d) >= 0);
      if (want !== !!ui.padDown[d]) {
        ui.padDown[d] = want;
        g.press(d, want);
      }
    }
    var prev = ui.padPrev;
    if (st.action && !prev.action) {
      if (g.mode === 'over') restartGame();
      else if (g.paused) togglePause();
      else if (cart.controls.indexOf('action') >= 0) g.press('action', true);
    } else if (!st.action && prev.action) {
      if (g.cart.controls.indexOf('action') >= 0) g.press('action', false);
    }
    if (st.pause && !prev.pause) {
      if (ui.game.mode === 'over') restartGame(); else togglePause();
    }
    if (st.prevGame && !prev.prevGame) cycleCartridge(-1);
    if (st.nextGame && !prev.nextGame) cycleCartridge(1);
    // The cartridge may have changed above (selectCartridge resets padPrev);
    // always remember the current button edges so a held L1/R1 does not skip
    // two cartridges on the next live frame.
    if (ui) {
      ui.padPrev = {
        action: st.action, pause: st.pause, prevGame: st.prevGame, nextGame: st.nextGame
      };
    }
  }
  function setPad(live, connected) {
    if (!ui) return;
    var st = padStateFromLive(live);
    var wasConnected = ui.padConnected;
    ui.padConnected = (connected === undefined) ? ui.padConnected : !!connected;
    ui.padState = st;
    if (ui.active) applyPadInput(st);
    if (wasConnected !== ui.padConnected) ui.lastDom = 0;
  }

  function audioRoleLabel(role) {
    var map = {
      effects: uiT('эффекты и джинглы', 'effects & jingles'),
      melody: uiT('мелодия темы', 'theme melody'),
      bass: uiT('бас', 'bass'),
      harmony: uiT('гармония', 'harmony'),
      rhythm: uiT('ритм', 'rhythm'),
      strings: uiT('струнные', 'strings'),
      choir: uiT('хор', 'choir'),
      brass: uiT('медные', 'brass'),
      woodwinds: uiT('духовые', 'woodwinds'),
      keyboards: uiT('клавишные', 'keyboards'),
      harp: uiT('арфа', 'harp'),
      percussion: uiT('оркестровая перкуссия', 'orchestral percussion'),
      drums: uiT('ударные', 'drums'),
      synth: uiT('синтезатор', 'synth')
    };
    return map[role] || String(role || '');
  }
  function audioInstrumentName(it) {
    if (!it) return '';
    if (it.id === 'piezo') return uiT('Пьезо-пищалка ИМ', 'IM piezo buzzer');
    if (it.id === 'drums' && !it.name_en) return uiT('Аркадные ударные', 'Arcade drums');
    if (it.name_en) return uiT(String(it.name || ''), String(it.name_en));
    return String(it.name || it.id || '');
  }
  function audioThemeTitle(plan) {
    var th = (plan && plan.theme) || {};
    if (th.id === 'tokyo-drift') return uiT('Токийский дрифт · ремикс', 'Tokyo Drift · rework');
    if (th.id && th.id.indexOf('variant-') === 0) {
      var n = th.id.slice(8);
      return uiT('Вариант ' + n, 'Variant ' + n);
    }
    var songs = {
      'song-racer': ['Неоновый рейсер · Synthwave', 'Neon Racer · Synthwave'],
      'song-toon': ['Погоня в мультике · Toon-Polka', 'Toon Chase · Cartoon Polka'],
      'song-kitchen': ['Фанк-кухня · Disco-Funk', 'Funky Kitchen · Disco-Funk'],
      'song-ocean': ['Шёпот океана · Cinematic Ambient', 'Ocean Whisper · Cinematic Ambient']
    };
    if (th.id && songs[th.id]) return uiT(songs[th.id][0], songs[th.id][1]);
    var masters = {
      'master-epic': ['Мастер-оркестр · Эпический', 'Master Orchestra · Epic'],
      'master-hybrid': ['Мастер-оркестр · Гибридный', 'Master Orchestra · Hybrid'],
      'master-chamber': ['Мастер-оркестр · Камерный', 'Master Orchestra · Chamber'],
      'master-arcade': ['Мастер-оркестр · Аркадный', 'Master Orchestra · Arcade']
    };
    if (th.id && masters[th.id]) return uiT(masters[th.id][0], masters[th.id][1]);
    var learned = {
      'learned-endfield': ['Выучено: Arknights Endfield', 'Learned: Arknights Endfield'],
      'learned-shirabe': ['Выучено: Shirabe', 'Learned: Shirabe'],
      'learned-winter': ['Выучено: Winter', 'Learned: Winter'],
      'learned-threelaps': ['Выучено: Three Laps', 'Learned: Three Laps'],
      'learned-renegade': ['Выучено: Renegade', 'Learned: Renegade'],
      'learned-radcat': ['Выучено: Rad Cat', 'Learned: Rad Cat'],
      'learned-interstellar': ['Выучено: Interstellar', 'Learned: Interstellar'],
      'learned-theline': ['Выучено: The Line', 'Learned: The Line'],
      'learned-popstars': ['Выучено: POP/STARS', 'Learned: POP/STARS'],
      'learned-knowmyname': ['Выучено: Know My Name', 'Learned: Know My Name'],
      'learned-firestarter': ['Выучено: Firestarter', 'Learned: Firestarter']
    };
    if (th.id && learned[th.id]) return uiT(learned[th.id][0], learned[th.id][1]);
    return String(th.title || '');
  }
  function audioConductor(plan) {
    if (!plan) return null;
    return (plan.music && plan.music.conductor) || (plan.theme && plan.theme.conductor) ||
      (plan.orchestra && plan.orchestra.conductor) || null;
  }
  function audioConductorText(plan) {
    var c = audioConductor(plan);
    if (!c || !c.moves || !c.moves.length) return '';
    var names = c.moves.map(function (m) { return uiT(String(m.label || m.kind || ''), String(m.label_en || m.label || m.kind || '')); });
    var lo = Math.round(Number(c.min_bpm) || 0), hi = Math.round(Number(c.max_bpm) || 0);
    return uiT('темп ', 'tempo ') + lo + '–' + hi + ' BPM · ' + names.join(' → ');
  }
  function audioFamiliesText(plan) {
    var orc = (plan && plan.orchestra) || {};
    if (!orc.families || !orc.families.length) return '';
    return orc.families.map(function (f) { return uiT(String(f.label || f.id || ''), String(f.label_en || f.label || f.id || '')); }).join(', ');
  }
  function audioKindLabel(kind) {
    var map = {
      start: uiT('джингл старта', 'start jingle'),
      over: uiT('джингл финала', 'game-over jingle'),
      reward: uiT('награда', 'reward'),
      positive: uiT('удачное действие', 'positive'),
      negative: uiT('ошибка / урон', 'miss / damage'),
      alarm: uiT('тревога', 'alarm'),
      blip: uiT('короткий сигнал', 'short blip')
    };
    return map[kind] || String(kind || '');
  }
  function prepareGameAudio(cart) {
    if (!ui || !cart) return;
    ui.audio.plan = null;
    ui.audio.prepared = false;
    ui.audio.busy = false;
    ui.audio.error = '';
    ui.audio.message = '';
    ui.audio.playback = null;
    ui.audio.live = null;
    ui.audio.lastEvent = null;
    ui.audio.pending = [];
    ui.audio.outbox = [];
    if (ui.audio.flushTimer) { clearTimeout(ui.audio.flushTimer); ui.audio.flushTimer = null; }
    stopAudioStatusPoll();
    var bridge = hostBridge;
    if (!bridge || typeof bridge.prepare !== 'function') {
      ui.audio.error = uiT('Мост аудиодвижка недоступен', 'Audio engine bridge is unavailable');
      ui.lastDom = 0;
      return;
    }
    var id = cart.id;
    var seq = (ui.audio.reqSeq = (ui.audio.reqSeq || 0) + 1);
    ui.audio.busy = true;
    var payload = {
      id: cart.id, title: cart.title, tag: cart.tag || '', tick_ms: cart.tickMs,
      controls: cart.controls.slice(), sounds: cart.sounds.slice()
    };
    if (ui.audio.themeChoice) payload.theme = ui.audio.themeChoice;
    if (ui.audio.conductorChoice) payload.conductor = ui.audio.conductorChoice;
    if (ui.audio.bitChoice === '8' || ui.audio.bitChoice === '16' || ui.audio.bitChoice === '32') payload.bit = Number(ui.audio.bitChoice);
    bridge.prepare(payload).then(function (st) {
      if (!ui || !ui.game || ui.game.cart.id !== id || seq !== ui.audio.reqSeq) return;
      ui.audio.busy = false;
      if (st && st.plan) {
        ui.audio.plan = st.plan;
        ui.audio.prepared = true;
        ui.audio.playback = st.playback || null;
        var pending = (ui.audio.pending || []).slice();
        ui.audio.pending = [];
        for (var i = 0; i < pending.length; i++) queueGameAudioEvent(pending[i]);
        scheduleGameAudioFlush();
      } else {
        ui.audio.error = uiT('Аудиодвижок не вернул план', 'The audio engine returned no plan');
      }
      ui.lastDom = 0;
      updateDom();
    }).catch(function (err) {
      if (!ui || !ui.game || ui.game.cart.id !== id || seq !== ui.audio.reqSeq) return;
      ui.audio.busy = false;
      ui.audio.error = String((err && err.message) || err || 'error');
      ui.lastDom = 0;
      updateDom();
    });
  }
  function applyAudioStatus(st) {
    if (!ui || !st) return;
    ui.audio.playback = st.playback || null;
    ui.audio.live = st.live || null;
    if (st.last_event) ui.audio.lastEvent = st.last_event;
    ui.audio.error = st.last_error ? String(st.last_error) : '';
    ui.lastDom = 0;
  }
  // 0.2.11-beta.1: while the live mixer is playing, refresh the counters
  // (played events, ducking, loop position) a few times per second so the
  // "Звук игры" card reflects what the engine is actually doing.
  function stopAudioStatusPoll() {
    if (ui && ui.audio.statusTimer) { clearTimeout(ui.audio.statusTimer); ui.audio.statusTimer = null; }
  }
  function scheduleAudioStatusPoll() {
    if (!ui || ui.audio.statusTimer) return;
    if (!hostBridge || typeof hostBridge.status !== 'function') return;
    ui.audio.statusTimer = setTimeout(function () {
      if (!ui) return;
      ui.audio.statusTimer = null;
      if (!ui.active) return;
      var pb = ui.audio.playback || {};
      if (pb.state !== 'playing' && pb.state !== 'paused') return;
      var id = ui.game ? ui.game.cart.id : '';
      hostBridge.status().then(function (st) {
        if (!ui || (ui.game && ui.game.cart.id !== id)) return;
        // Ignore a stale "playing" reply that raced with a pause request.
        if (st && ui.game && ui.game.paused && st.playback && st.playback.state === 'playing') return;
        if (st) applyAudioStatus(st);
        var pb2 = ui.audio.playback || {};
        if (pb2.state === 'playing') scheduleAudioStatusPoll();
      }).catch(function () { /* ignore */ });
    }, 350);
  }
  // 0.2.11-beta: events are coalesced into one batch request per ~35 ms tick so
  // the engine can accept up to 128 events/s (and bursts inside a game tick).
  function queueGameAudioEvent(name) {
    if (!ui) return;
    ui.audio.outbox.push(String(name));
    if (ui.audio.outbox.length >= 256) { flushGameAudioEvents(); return; }
    scheduleGameAudioFlush();
  }
  function scheduleGameAudioFlush() {
    if (!ui || ui.audio.flushTimer) return;
    ui.audio.flushTimer = setTimeout(function () {
      if (!ui) return;
      ui.audio.flushTimer = null;
      flushGameAudioEvents();
    }, 35);
  }
  function flushGameAudioEvents() {
    if (!ui || !hostBridge || typeof hostBridge.events !== 'function') return;
    var outbox = ui.audio.outbox || [];
    if (!outbox.length) return;
    var batch = outbox.splice(0, 256);
    var id = ui.game ? ui.game.cart.id : '';
    hostBridge.events(batch).then(function (st) {
      if (!ui || (ui.game && ui.game.cart.id !== id)) return;
      applyAudioStatus(st);
      scheduleAudioStatusPoll();
    }).catch(function (err) {
      if (!ui) return;
      ui.audio.error = String((err && err.message) || err || 'error');
      ui.lastDom = 0;
    });
    if (outbox.length) scheduleGameAudioFlush();
  }
  function onAudioAction(action) {
    if (!ui || !hostBridge || !ui.audio.prepared || ui.audio.busy) return;
    if (action === 'theme' || action === 'preview') {
      if (typeof hostBridge[action] !== 'function') return;
      ui.audio.busy = true;
      ui.audio.error = '';
      ui.audio.message = action === 'theme' ? uiT('Играет тема…', 'Playing the theme…') : uiT('Играет тема и эффекты…', 'Playing theme and effects…');
      updateDom();
      hostBridge[action]().then(function (st) {
        if (st) {
          ui.audio.playback = st.playback || null;
          ui.audio.error = st.last_error ? String(st.last_error) : '';
        }
        ui.audio.busy = false;
        ui.lastDom = 0;
        updateDom();
      }).catch(function (err) {
        ui.audio.busy = false;
        ui.audio.error = String((err && err.message) || err || 'error');
        ui.lastDom = 0;
        updateDom();
      });
    } else if (action === 'wav' || action === 'flac') {
      if (typeof hostBridge.download !== 'function') return;
      ui.audio.busy = true;
      ui.audio.error = '';
      var exportBits = 16;
      if (ui.audio.bitChoice === '8' || ui.audio.bitChoice === '16' || ui.audio.bitChoice === '32') exportBits = Number(ui.audio.bitChoice);
      else if (ui.audio.plan && ui.audio.plan.theme && ui.audio.plan.theme.kind === 'learned' && ui.audio.plan.theme.bit) exportBits = Number(ui.audio.plan.theme.bit.bits) || 16;
      if (action === 'flac' && exportBits !== 8 && exportBits !== 16) exportBits = 16;
      ui.audio.message = uiT('Сохраняем ', 'Saving ') + action.toUpperCase() + ' (' + exportBits + ' ' + uiT('бит', 'bit') + ')…';
      updateDom();
      hostBridge.download(action, exportBits).then(function (res) {
        ui.audio.busy = false;
        ui.audio.message = uiT('Сохранено: ', 'Saved: ') + res.filename + ' (' + res.bytes + ' ' + uiT('байт', 'bytes') + ')';
        ui.lastDom = 0;
        updateDom();
      }).catch(function (err) {
        ui.audio.busy = false;
        ui.audio.error = String((err && err.message) || err || 'error');
        ui.lastDom = 0;
        updateDom();
      });
    }
  }
  function makeGame(cart) {
    var seed = ((Date.now() & 0xffffffff) ^ Math.floor(Math.random() * 0x7fffffff)) >>> 0;
    var g = new Game(cart, {
      seed: seed,
      onSound: function (ev) {
        if (!ui) return;
        ui.sound.push(ev.name);
        if (ui.sound.length > 8) ui.sound.shift();
        if (ui.audio && ui.audio.prepared) queueGameAudioEvent(ev.name);
        else if (ui.audio) {
          ui.audio.pending.push(ev.name);
          if (ui.audio.pending.length > 8) ui.audio.pending.shift();
        }
        ui.lastDom = 0;
      },
      onOver: function (game) {
        noteBest(game.cart.id, game.vars.score);
        ui.lastDom = 0;
      }
    });
    return g;
  }

  function selectCartridge(id) {
    if (!ui) return;
    var cart = getCartridge(id);
    if (ui.game) releasePadControls();
    ui.currentId = id;
    ui.sound = [];
    ui.lastDom = 0;
    ui.padDown = { left: false, right: false, up: false, down: false };
    ui.padPrev = emptyPadEdges();
    try { window.localStorage.setItem('dsm-electronika-last', id); } catch (_) { /* ignore */ }
    ui.game = makeGame(cart);
    ui.game.startPaused();
    ui.awaitingStart = true;
    prepareGameAudio(cart);
    var cards = ui.host.querySelectorAll('[data-el-game]');
    for (var i = 0; i < cards.length; i++) {
      var on = cards[i].dataset.elGame === id;
      cards[i].classList.toggle('is-active', on);
      cards[i].setAttribute('aria-pressed', on ? 'true' : 'false');
    }
    var parsed = ui.host.querySelector('#el-parsed');
    if (parsed) parsed.innerHTML = parsedHtml(cart);
    updateDom();
    renderOnce();
  }

  function restartGame() {
    if (!ui || !ui.game) return;
    if (hostBridge && typeof hostBridge.resume === 'function') { try { hostBridge.resume(); } catch (_) {} }
    ui.game.restart();
    ui.awaitingStart = false;
    ui.sound = [];
    ui.audio.message = '';
    ui.lastDom = 0;
    updateDom();
    renderOnce();
  }
  function togglePause() {
    if (!ui || !ui.game) return;
    if (ui.game.mode === 'over') { restartGame(); return; }
    var wasPaused = !!ui.game.paused;
    ui.game.setPaused(!wasPaused);
    if (ui.game.paused) {
      stopAudioStatusPoll();
      if (ui.audio && ui.audio.playback) ui.audio.playback.state = 'paused';
      if (hostBridge && typeof hostBridge.pause === 'function') {
        try {
          var pr = hostBridge.pause();
          if (pr && typeof pr.then === 'function') pr.then(function (st) { if (ui && st) { applyAudioStatus(st); updateDom(); } });
        } catch (_) { /* ignore */ }
      }
    } else {
      if (ui.audio && ui.audio.playback) ui.audio.playback.state = 'playing';
      if (hostBridge && typeof hostBridge.resume === 'function') {
        try {
          var rr = hostBridge.resume();
          if (rr && typeof rr.then === 'function') rr.then(function (st) { if (ui && st) { applyAudioStatus(st); updateDom(); } scheduleAudioStatusPoll(); });
        } catch (_) { /* ignore */ }
      }
      scheduleAudioStatusPoll();
      // First resume after opening a cartridge: play the start jingle now.
      if (ui.awaitingStart) {
        ui.awaitingStart = false;
        ui.game.sfx('start');
      }
    }
    ui.lastDom = 0;
    updateDom();
    renderOnce();
  }

  function updateDom() {
    if (!ui || !ui.game) return;
    var g = ui.game, cart = g.cart, host = ui.host;
    var cards = host.querySelectorAll('[data-el-game]');
    for (var i = 0; i < cards.length; i++) {
      var on = cards[i].dataset.elGame === cart.id;
      cards[i].classList.toggle('is-active', on);
      cards[i].setAttribute('aria-pressed', on ? 'true' : 'false');
    }
    var info = host.querySelector('#el-info');
    if (info) {
      info.innerHTML =
        '<div class="eyebrow">' + esc(cart.tag || 'Электроника') + '</div>' +
        '<h3 class="el-info-title">' + esc(cart.title) + '</h3>' +
        '<p class="el-info-hint">' + esc(cart.hint) + '</p>' +
        '<div class="el-stats">' +
          '<div><span>Счёт</span><b id="el-score">' + esc(padScore(g.vars.score)) + '</b></div>' +
          '<div><span>Рекорд</span><b id="el-best">' + esc(padScore(getBest(cart.id))) + '</b></div>' +
          '<div><span>Статус</span><b id="el-mode">' + esc(modeLabel(g)) + '</b></div>' +
        '</div>' +
        '<p class="hint el-keys">' + esc(uiT(
          (cart.controls.indexOf('left') >= 0 || cart.controls.indexOf('right') >= 0 ? 'Клавиатура: ← / → или A / D — движение · ' : 'Клавиатура: ') + 'Enter / Space — старт, заново или продолжить',
          (cart.controls.indexOf('left') >= 0 || cart.controls.indexOf('right') >= 0 ? 'Keyboard: ← / → or A / D — move · ' : 'Keyboard: ') + 'Enter / Space — start, restart or resume'
        )) + '</p>';
    }
    var padStatus = host.querySelector('#el-pad-status');
    if (padStatus) {
      var on = !!(ui.padConnected);
      padStatus.classList.toggle('is-on', on);
      padStatus.textContent = on
        ? uiT('Геймпад подключён · общий live-поток приложения', 'Gamepad connected · shared app live stream')
        : uiT('Геймпад не подключён · клавиатура или кнопки под экраном', 'Gamepad not connected · use the keyboard or buttons below');
    }
    var status = host.querySelector('#el-status');
    if (status) {
      status.textContent = g.lastError ? uiT('Ошибка: ', 'Error: ') + g.lastError : '';
      status.hidden = !g.lastError;
    }
    var pauseBtn = host.querySelector('[data-el-action="pause"]');
    var restartBtn = host.querySelector('[data-el-action="restart"]');
    var pausedNow = g.mode === 'playing' && !!g.paused;
    if (pauseBtn) {
      pauseBtn.hidden = g.mode === 'over';
      pauseBtn.textContent = pausedNow ? uiT('Продолжить', 'Resume') : uiT('Пауза', 'Pause');
      pauseBtn.classList.toggle('btn-primary', pausedNow);
      pauseBtn.classList.toggle('btn-ghost', !pausedNow);
    }
    if (restartBtn) {
      restartBtn.textContent = uiT('Заново', 'Restart');
      restartBtn.classList.toggle('btn-primary', !pausedNow);
      restartBtn.classList.toggle('btn-soft', pausedNow);
    }
    var sound = host.querySelector('#el-sound');
    if (sound) sound.textContent = ui.sound && ui.sound.length ? ui.sound.slice(-4).join(' · ') : '—';
    var state = host.querySelector('#el-state');
    if (state) state.textContent = JSON.stringify(g.snapshot(), null, 1);
    updateAudioCardDom();
  }

  function updateAudioCardDom() {
    if (!ui) return;
    var host = ui.host, a = ui.audio || {};
    var aStatus = host.querySelector('#el-audio-status');
    if (aStatus) {
      if (a.error) aStatus.textContent = uiT('Ошибка звука: ', 'Audio error: ') + a.error;
      else if (!a.prepared) aStatus.textContent = a.busy
        ? uiT('Движок готовит инструменты, партитуру и эффекты…', 'The engine is preparing instruments, score and effects…')
        : uiT('Звук ещё не подготовлен.', 'Audio is not prepared yet.');
      else {
        var plan = a.plan || {}, key = plan.key || {}, pb = a.playback || {}, th = plan.theme || {};
        var loopText = Number(th.loop_seconds || 0).toFixed(1).replace('.', ',') + ' ' + uiT('с', 's');
        var cText0 = audioConductorText(plan);
        aStatus.textContent = uiT('Готово: ', 'Ready: ') + uiT('инструменты: ', 'instruments: ') + (plan.instruments || []).length +
          ' · ' + audioThemeTitle(plan) + ' · ' + (key.bpm || '—') + ' BPM · ' + loopText +
          (cText0 ? ' · ' + cText0 : '') + ' · ' +
          uiT('эффекты: ', 'effects: ') + (plan.effects || []).length +
          (a.lastEvent ? ' · ' + uiT('событие: ', 'event: ') + a.lastEvent : '') +
          (pb.state === 'playing' ? ' · ' + uiT('играет', 'playing') : (pb.state === 'paused' ? ' · ' + uiT('пауза', 'paused') : ''));
      }
    }
    var aPlan = host.querySelector('#el-audio-plan');
    if (aPlan) {
      if (!a.prepared) aPlan.innerHTML = '';
      else {
        var p = a.plan || {}, k = p.key || {}, sc = p.score || {};
        var inst = (p.instruments || []).map(function (it) {
          return '<span class="el-audio-chip"><b>' + esc(audioInstrumentName(it)) + '</b> ' + esc(audioRoleLabel(it.role)) + '</span>';
        }).join('');
        var fx = (p.effects || []).map(function (ef) {
          return '<span class="el-audio-chip el-audio-fx"><b>' + esc(ef.name) + '</b> ' + esc(audioKindLabel(ef.kind)) + '</span>';
        }).join('');
        var th = p.theme || {};
        var loopSec = Number(th.loop_seconds || 0);
        var loopLabel = loopSec > 0 ? (loopSec.toFixed(1).replace('.', ',') + ' ' + uiT('с · ', 's · ')) : '';
        aPlan.innerHTML =
          '<div class="el-audio-group"><span class="el-mini-label">' + esc(uiT('Инструменты', 'Instruments')) + '</span><div class="el-audio-chips">' + inst + '</div></div>' +
          '<div class="el-audio-group"><span class="el-mini-label">' + esc(uiT('Партитура', 'Score')) + ': ' + esc(audioThemeTitle(p)) + ' · ' + esc(String(k.root || '')) + ' ' + esc(String(k.scale || '')) + ' · ' + esc(String(th.bpm || k.bpm || '')) + ' BPM · ' + esc(loopLabel) + esc(uiT('непрерывный луп', 'continuous loop')) + (th.bit ? ' · ' + esc(uiT(String(th.bit.label || ''), String(th.bit.label_en || th.bit.label || ''))) : '') + '</span></div>' +
          (function () {
            var sg = th.song;
            if (!sg || th.kind !== 'song') return '';
            var formTxt = (sg.form || []).map(function (f) {
              return uiT(String(f.label || f.role || ''), String(f.label_en || f.role || '')) + ' ' + String(f.bars || '');
            }).join(' · ');
            var cond = sg.conditioning || {};
            var tags = (sg.tags || []).join(', ');
            return '<div class="el-audio-group el-audio-song"><span class="el-mini-label">' + esc(uiT('Песня', 'Song')) + ': ' +
              esc(uiT(String(sg.style_label || ''), String(sg.style_label_en || sg.style_label || ''))) + ' · ' + esc(String(sg.genre || '')) +
              (tags ? ' · ' + esc(tags) : '') +
              ' · ' + esc(uiT('секции', 'sections')) + ': ' + esc(formTxt) +
              ' · ' + esc(uiT('мотивы', 'motifs')) + ': ' + esc(String((sg.motifs || []).length)) +
              (cond.summary ? ' · ' + esc(uiT('условие', 'conditioning')) + ': ' + esc(String(cond.summary)) : '') + '</span></div>';
          })() +
          (function () {
            var cT = audioConductorText(p), fT = audioFamiliesText(p);
            if (!cT && !fT) return '';
            return '<div class="el-audio-group"><span class="el-mini-label">' + esc(uiT('Дирижёр', 'Conductor')) + ': ' + esc(cT) + (fT ? ' · ' + esc(uiT('секции', 'sections')) + ': ' + esc(fT) : '') + '</span></div>';
          })() +
          '<div class="el-audio-group"><span class="el-mini-label">' + esc(uiT('Эффекты', 'Effects')) + '</span><div class="el-audio-chips">' + fx + '</div></div>';
      }
    }
    var aMsg = host.querySelector('#el-audio-msg');
    if (aMsg) aMsg.textContent = a.message || '';
    var buttons = host.querySelectorAll('[data-el-audio]');
    for (var i = 0; i < buttons.length; i++) buttons[i].disabled = !a.prepared || !!a.busy || !!a.error && !a.plan;
  }

  function renderOnce() {
    if (!ui || !ui.game || !ui.ctx) return;
    var r = ui.game.renderOps();
    drawDevice(ui.ctx, ui.game.cart, ui.game, r);
  }

  function frame(ts) {
    if (!ui || !ui.active) { if (ui) ui.raf = 0; return; }
    ui.raf = window.requestAnimationFrame(frame);
    if (!ui.lastTs) ui.lastTs = ts;
    var dt = Math.max(0, Math.min(120, ts - ui.lastTs));
    ui.lastTs = ts;
    if (ui.game) ui.game.advance(dt);
    renderOnce();
    if (ts - ui.lastDom > 120) { ui.lastDom = ts; updateDom(); }
  }

  function mount(host) {
    if (!host) return;
    if (ui && ui.host === host) return;
    var carts = getCartridges();
    if (!carts.length) {
      host.innerHTML = '<div class="card about-doc"><div class="about-doc-body"><p class="hint">Картриджи «Электроники» не загружены.</p></div></div>';
      return;
    }
    buildUi(host);
    var canvas = host.querySelector('#el-canvas');
    var ctx = canvas ? canvas.getContext('2d') : null;
    ui = {
      host: host, canvas: canvas, ctx: ctx, active: false, raf: 0, lastTs: 0, lastDom: 0,
      carts: carts, currentId: '', game: null, bests: loadBests(), sound: [],
      awaitingStart: true,
      audio: { plan: null, prepared: false, busy: false, error: '', message: '', playback: null, live: null, lastEvent: null, pending: [], outbox: [], flushTimer: null, statusTimer: null, themeChoice: '', conductorChoice: '', bitChoice: '', reqSeq: 0 },
      padConnected: false, padState: padStateFromLive(null),
      padDown: { left: false, right: false, up: false, down: false },
      padPrev: emptyPadEdges()
    };
    var games = host.querySelector('#el-games');
    if (games) {
      games.innerHTML = carts.map(function (c) {
        return '<button type="button" class="el-game-card" data-el-game="' + esc(c.id) + '" aria-pressed="false">' +
          '<span class="el-game-title">' + esc(c.title) + '</span>' +
          '<span class="el-game-tag">' + esc(c.tag || c.id) + '</span></button>';
      }).join('');
    }
    bindUi(host);
    var last = '';
    try { last = window.localStorage.getItem('dsm-electronika-last') || ''; } catch (_) { last = ''; }
    var first = carts.some(function (c) { return c.id === last; }) ? last : (carts[0] && carts[0].id);
    if (first) selectCartridge(first);
  }

  function setActive(active) {
    if (!ui) return;
    active = !!active;
    if (ui.active === active) {
      if (active) { ui.lastTs = 0; if (!ui.raf) ui.raf = window.requestAnimationFrame(frame); updateDom(); renderOnce(); }
      return;
    }
    ui.active = active;
    if (active) {
      ui.lastTs = 0; ui.lastDom = 0;
      ui.padDown = { left: false, right: false, up: false, down: false };
      ui.padPrev = emptyPadEdges();
      if (!ui.raf) ui.raf = window.requestAnimationFrame(frame);
      if (ui.game && !ui.audio.prepared && !ui.audio.busy) prepareGameAudio(ui.game.cart);
      updateDom(); renderOnce();
      if (ui.game) applyPadInput(ui.padState);
    } else {
      if (ui.raf) { window.cancelAnimationFrame(ui.raf); ui.raf = 0; }
      releasePadControls();
      if (ui.game) {
        ui.game.releaseAll();
        // Leaving the screen pauses the game and releases the WASAPI stream;
        // returning pauses until the player resumes (or restarts).
        if (ui.game.mode === 'playing' && !ui.game.paused) ui.game.setPaused(true);
      }
      ui.audio.outbox = [];
      ui.audio.live = null;
      stopAudioStatusPoll();
      if (ui.audio.flushTimer) { clearTimeout(ui.audio.flushTimer); ui.audio.flushTimer = null; }
      if (hostBridge && typeof hostBridge.stop === 'function') { try { hostBridge.stop(); } catch (_) { /* ignore */ } }
      updateDom();
    }
  }

  function setHostBridge(bridge) {
    hostBridge = bridge || null;
    if (ui && ui.active && ui.game && !ui.audio.prepared && !ui.audio.busy) prepareGameAudio(ui.game.cart);
  }

  function refreshUi() {
    if (!ui) return;
    ui.lastDom = 0;
    updateDom();
    renderOnce();
  }

  function unmount() {
    if (!ui) return;
    if (ui.raf) window.cancelAnimationFrame(ui.raf);
    releasePadControls();
    ui.active = false; ui.raf = 0;
  }

  /* ---------------------------------------------------------------------- *
   *  Self-tests (used by CDP QA and available from the console)
   * ---------------------------------------------------------------------- */
  function runSelfTests() {
    var report = { ok: true, parsed: [], games: [], errors: [] };
    function err(msg) { report.ok = false; report.errors.push(String(msg)); }
    // Parser rejects malformed cartridges.
    try { parseCartridge({}); err('parser accepted an empty cartridge'); } catch (_) { /* expected */ }
    try { parseCartridge({ id: 'x', title: 'X', controls: ['nope'], render: function () {} }); err('parser accepted an unknown control'); } catch (_) { /* expected */ }
    // RC9.5: the End/pause bubble must sit inside the LCD and be centred.
    var or = overlayRect();
    if (!(or.x >= 12 && or.y >= 12 && or.x + or.w <= LCD_W - 12 && or.y + or.h <= LCD_H - 12)) err('overlay bubble is outside the LCD');
    if (Math.abs((or.x + or.w / 2) - LCD_W / 2) > 0.5) err('overlay bubble is not horizontally centred');
    report.overlay = or;
    // RC9.5: gamepad mapping from the host live stream (D-pad, stick, cross, options, L1/R1).
    var p1 = padStateFromLive({ pressed: ['dpad_right', 'cross', 'options'], lx: 128, ly: 128 });
    if (!p1.right || !p1.action || !p1.pause || p1.left) err('pad mapping dpad/cross/options failed');
    var p2 = padStateFromLive({ pressed: [], lx: 240, ly: 20 });
    if (!p2.right || !p2.up || p2.left || p2.down || p2.action) err('pad mapping left stick axes failed');
    var p3 = padStateFromLive(null);
    if (p3.left || p3.right || p3.up || p3.down || p3.action || p3.pause) err('empty pad state must be neutral');
    var carts = getCartridges();
    if (carts.length < 4) err('expected at least 4 cartridges, got ' + carts.length);
    carts.forEach(function (c) {
      report.parsed.push({ id: c.id, title: c.title, controls: c.controls.length, vars: c.parsed.varKeys.length, hooks: c.parsed.hooks.length, tickMs: c.tickMs });
      var row = { id: c.id, ok: false, score: 0, ticks: 0, mode: '', renderOps: 0, events: [] };
      try {
        var g = new Game(c, { seed: 0x5eed1234 });
        g.start();
        if (g.mode !== 'playing') err(c.id + ': did not start');
        if (!g.events.some(function (e) { return e.name === 'start'; })) err(c.id + ': no start sound event');
        var ops = g.renderOps();
        row.renderOps = ops.ops.length;
        if (ops.error) err(c.id + ': render error: ' + ops.error);
        if (row.renderOps < 8) err(c.id + ': too few LCD ops: ' + row.renderOps);
        // Input response.
        var x0 = Number(g.vars.px !== undefined ? g.vars.px : g.vars.carX);
        if (c.controls.indexOf('right') >= 0) {
          g.press('right', true);
          for (var i = 0; i < 5; i++) g.stepOnce();
          g.press('right', false);
          for (var j = 0; j < 2; j++) g.stepOnce();
          var x1 = Number(g.vars.px !== undefined ? g.vars.px : g.vars.carX);
          if (!(x1 > x0)) err(c.id + ': right input did not move player (' + x0 + ' -> ' + x1 + ')');
          g.restart();
        }
        // Simple deterministic bot: catch good items / dodge bad ones; race game just drives.
        var steps = 0;
        for (var t = 0; t < 520 && g.mode === 'playing'; t++) {
          g.input.left = false; g.input.right = false;
          if (c.id === 'avtoslalom') {
            // choose the lane farthest from the nearest obstacle above the car
            var obs = Array.isArray(g.vars.obstacles) ? g.vars.obstacles : [];
            var lane = 1.5;
            var bestScore = 1e9;
            for (var li = 0; li < 4; li++) {
              var danger = 0;
              for (var oi = 0; oi < obs.length; oi++) {
                if (Math.abs(obs[oi].lane - li) < 0.75) danger += 1 / (Math.max(8, 250 - obs[oi].y));
              }
              var cost = danger * 1000 + Math.abs(li - g.vars.carX) * 0.1;
              if (cost < bestScore) { bestScore = cost; lane = li; }
            }
            if (g.vars.carX < lane - 0.15) g.input.right = true;
            else if (g.vars.carX > lane + 0.15) g.input.left = true;
          } else {
            var items = Array.isArray(g.vars.items) ? g.vars.items : (Array.isArray(g.vars.eggs) ? g.vars.eggs : []);
            var bad = c.id === 'vesely-povar' ? { coal: 1 } : (c.id === 'tainy-okeana' ? { jelly: 1 } : {});
            var target = 1.5, bestY = -1;
            for (var k = 0; k < items.length; k++) {
              var it = items[k];
              if (!bad[it.type] && it.y > bestY) { bestY = it.y; target = it.lane + 0.5; }
            }
            if (bestY < 0) target = 1.5;
            // dodge a nearby bad item on our lane when it is about to land
            for (var b = 0; b < items.length; b++) {
              var bi = items[b];
              if (bad[bi.type] && bi.y > 150 && Math.abs((bi.lane + 0.5) - g.vars.px) < 0.75) {
                target = (bi.lane + 0.5) < g.vars.px ? Math.min(3, bi.lane + 1.6) : Math.max(0, bi.lane - 1.6);
              }
            }
            if (g.vars.px < target - 0.12) g.input.right = true;
            else if (g.vars.px > target + 0.12) g.input.left = true;
          }
          g.stepOnce();
          steps += 1;
        }
        row.ticks = g.ticks;
        row.mode = g.mode;
        row.score = Number(g.vars.score) || 0;
        row.events = g.events.slice(-6).map(function (e) { return e.name; });
        row.lastError = g.lastError;
        if (g.lastError) err(c.id + ': runtime error: ' + g.lastError);
        if (row.ticks < 50) err(c.id + ': simulation too short (' + row.ticks + ')');
        if (row.score <= 0) err(c.id + ': bot scored 0 after ' + row.ticks + ' ticks');
        row.ok = true;
      } catch (ex) {
        row.error = String(ex && ex.message || ex);
        err(c.id + ': ' + row.error);
      }
      report.games.push(row);
    });
    return report;
  }

  window.Electronika = {
    version: ENGINE_VERSION,
    LCD_W: LCD_W, LCD_H: LCD_H,
    parseCartridge: parseCartridge,
    registerCartridge: registerCartridge,
    getCartridges: getCartridges,
    getCartridge: getCartridge,
    createGame: function (idOrCart, opts) {
      var cart = typeof idOrCart === 'string' ? getCartridge(idOrCart) : parseCartridge(idOrCart);
      return new Game(cart, opts || {});
    },
    mount: mount,
    unmount: unmount,
    setActive: setActive,
    setPad: setPad,
    setHostBridge: setHostBridge,
    refreshUi: refreshUi,
    __test: {
      run: runSelfTests,
      overlayRect: overlayRect,
      padStateFromLive: padStateFromLive,
      state: function () {
        if (!ui || !ui.game) return null;
        return {
          id: ui.game.cart.id, mode: ui.game.mode, paused: !!ui.game.paused,
          awaitingStart: !!ui.awaitingStart,
          vars: clone(ui.game.vars), padConnected: !!ui.padConnected,
          audio: {
            prepared: !!ui.audio.prepared,
            busy: !!ui.audio.busy,
            error: ui.audio.error || '',
            lastEvent: ui.audio.lastEvent || null,
            instruments: ui.audio.plan ? (ui.audio.plan.instruments || []).length : 0,
            effects: ui.audio.plan ? (ui.audio.plan.effects || []).map(function (e) { return e.name; }) : [],
            bpm: ui.audio.plan && ui.audio.plan.key ? ui.audio.plan.key.bpm : null,
            scoreTracks: ui.audio.plan && ui.audio.plan.score ? (ui.audio.plan.score.tracks || []).length : 0,
            themeId: ui.audio.plan && ui.audio.plan.theme ? ui.audio.plan.theme.id : null,
            themeKind: ui.audio.plan && ui.audio.plan.theme ? (ui.audio.plan.theme.kind || 'chiptune') : null,
            loopSeconds: ui.audio.plan && ui.audio.plan.theme ? ui.audio.plan.theme.loop_seconds : null,
            orchestraStyle: ui.audio.plan && ui.audio.plan.orchestra ? ui.audio.plan.orchestra.style : null,
            songStyle: (function () { var th = ui.audio.plan && ui.audio.plan.theme; return th && th.song ? th.song.style : null; })(),
            songGenre: (function () { var th = ui.audio.plan && ui.audio.plan.theme; return th && th.song ? th.song.genre : null; })(),
            songForm: (function () { var th = ui.audio.plan && ui.audio.plan.theme; return th && th.song && th.song.form ? th.song.form.map(function (f) { return f.role; }) : []; })(),
            songSections: (function () { var th = ui.audio.plan && ui.audio.plan.theme; return th && th.song && th.song.form ? th.song.form.length : 0; })(),
            songMotifs: (function () { var th = ui.audio.plan && ui.audio.plan.theme; return th && th.song && th.song.motifs ? th.song.motifs.length : 0; })(),
            songConditioning: (function () { var th = ui.audio.plan && ui.audio.plan.theme; return th && th.song && th.song.conditioning ? th.song.conditioning.summary : null; })(),
            families: ui.audio.plan && ui.audio.plan.orchestra && ui.audio.plan.orchestra.families ? ui.audio.plan.orchestra.families.map(function (f) { return f.id; }) : [],
            conductorMoves: (function () { var c = audioConductor(ui.audio.plan); return c && c.moves ? c.moves.map(function (m) { return m.kind; }) : []; })(),
            tempoMin: (function () { var c = audioConductor(ui.audio.plan); return c ? c.min_bpm : null; })(),
            tempoMax: (function () { var c = audioConductor(ui.audio.plan); return c ? c.max_bpm : null; })(),
            themeChoice: ui.audio.themeChoice || '',
            conductorChoice: ui.audio.conductorChoice || '',
            bitChoice: ui.audio.bitChoice || '',
            bit: ui.audio.plan && ui.audio.plan.theme && ui.audio.plan.theme.bit ? ui.audio.plan.theme.bit.bits : null,
            bitRenderer: ui.audio.plan && ui.audio.plan.theme && ui.audio.plan.theme.bit ? ui.audio.plan.theme.bit.renderer : null,
            cardId: ui.audio.plan && ui.audio.plan.theme && ui.audio.plan.theme.card ? ui.audio.plan.theme.card.id : null,
            cardKey: ui.audio.plan && ui.audio.plan.theme && ui.audio.plan.theme.card ? ui.audio.plan.theme.card.key_name : null,
            cardBuild: ui.audio.plan && ui.audio.plan.theme && ui.audio.plan.theme.card ? ui.audio.plan.theme.card.build_index : null,
            queued: (ui.audio.outbox || []).length,
            live: ui.audio.live ? {
              state: ui.audio.live.active_voices !== undefined ? 'live' : null,
              activeVoices: ui.audio.live.active_voices || 0,
              eventsLastSecond: ui.audio.live.events_last_second || 0,
              accepted: ui.audio.live.accepted_events || 0,
              played: ui.audio.live.played_events || 0,
              rateLimited: ui.audio.live.rate_limited_events || 0,
              ducked: !!ui.audio.live.ducked
            } : null,
            playbackState: ui.audio.playback ? ui.audio.playback.state : null
          }
        };
      }
    }
  };
})();
