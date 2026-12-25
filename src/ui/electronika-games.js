/* ==========================================================================
 *  Электроника СССР — game cartridges (original LCD interpretations)
 *
 *  Four compact cartridge definitions for the engine in electronika.js:
 *    • Автослалом     — road, lane changes, oncoming cars, speed/time
 *    • Ну, погоди!    — catch falling eggs with a cart, 3 misses
 *    • Весёлый повар  — catch food in a pan, dodge coal
 *    • Тайны океана   — collect pearls/chests, dodge jellyfish
 *  Art is original vector LCD art (segments/icons/basic shapes); no copied
 *  film sprites or melodies. Mechanics are inspired by the classic handhelds.
 * ========================================================================== */
(function () {
  'use strict';
  var E = window.Electronika;
  if (!E) return;
  var LANES = [105, 195, 285, 375];
  var clamp = function (v, a, b) { return v < a ? a : (v > b ? b : v); };
  function lanePx(v) { return 105 + 90 * v; }

  function hudGhost(f, leftLabel, rightLabel, centerLabel, rightCount) {
    f.text(leftLabel, 16, 12, 11);
    f.text(rightLabel, 464, 12, 11, { align: 'right' });
    if (centerLabel) f.text(centerLabel, 240, 12, 11, { align: 'center' });
    f.digits('8888', 16, 20, 4, 22);
    var rc = rightCount || 2;
    var eight = '';
    for (var i = 0; i < rc; i++) eight += '8';
    f.digits(eight, 464, 20, rc, 22, { align: 'right' });
  }
  function hudLit(f, score, rightVal, rightCount) {
    f.digits(Math.floor(score), 16, 20, 4, 22);
    f.digits(rightVal, 464, 20, rightCount || 2, 22, { align: 'right' });
  }
  function livesIcons(f, lives, ghost) {
    for (var i = 0; i < 3; i++) {
      var on = ghost || i < lives;
      if (!on) continue;
      var cx = 222 + i * 18;
      if (ghost) {
        f.circle(cx, 32, 5, { stroke: true, lw: 2 });
      } else if (i < lives) {
        f.circle(cx, 32, 5);
      }
    }
  }
  function spark(f, cx, cy, r) {
    for (var i = 0; i < 6; i++) {
      var a = i * Math.PI / 3;
      f.line(cx + Math.cos(a) * (r * 0.5), cy + Math.sin(a) * (r * 0.5), cx + Math.cos(a) * r, cy + Math.sin(a) * r, 2.5);
    }
  }
  function crossAt(f, cx, cy, r) {
    f.line(cx - r, cy - r, cx + r, cy + r, 3);
    f.line(cx + r, cy - r, cx - r, cy + r, 3);
  }

  /* ====================================================================== *
   *  1. АВТОСЛАЛОМ (ИМ-23)
   * ====================================================================== */
  E.registerCartridge({
    id: 'avtoslalom',
    title: 'Автослалом',
    label: 'АВТОСЛАЛОМ',
    tag: 'ИМ-23 · 1985',
    hint: 'Держи дорогу: ←/→ перестраивайся между полосами, объезжай встречные машины и продержись 45 секунд.',
    tickMs: 50,
    controls: ['left', 'right'],
    sounds: ['start', 'pass', 'crash', 'over'],
    lcd: { bg: '#aebda6', ink: '#17231b', ghost: 'rgba(23,35,27,0.16)' },
    vars: { score: 0, time: 45, carX: 1.5, speed: 1, dist: 0, spawnIn: 14, obstacles: [], flash: 0 },
    step: function (g, tickMs) {
      var dt = tickMs / 1000, v = g.vars;
      v.time -= dt;
      if (v.time <= 0) { v.time = 0; g.end(); return; }
      if (g.input.left) v.carX -= 5.2 * dt;
      if (g.input.right) v.carX += 5.2 * dt;
      v.carX = clamp(v.carX, 0, 3);
      if (v.flash > 0) v.flash -= 1;
      v.dist += v.speed * 115 * dt;
      v.score += v.speed * 5.5 * dt;
      v.speed = 1 + Math.min(1.3, v.dist / 1700);
      v.spawnIn -= 1;
      if (v.spawnIn <= 0) {
        var lane = 0;
        for (var tries = 0; tries < 8; tries++) {
          lane = Math.floor(g.rand() * 4);
          var busy = false;
          for (var oi = 0; oi < v.obstacles.length; oi++) {
            if (v.obstacles[oi].lane === lane && v.obstacles[oi].y < 130) { busy = true; break; }
          }
          if (!busy) break;
        }
        v.obstacles.push({ lane: lane, y: 54 });
        v.spawnIn = Math.max(7, Math.round(15 - v.speed * 3));
      }
      var carPx = lanePx(v.carX);
      var fall = 2.6 + v.speed * 1.8;
      for (var i = v.obstacles.length - 1; i >= 0; i--) {
        var o = v.obstacles[i];
        o.y += fall;
        var ox = lanePx(o.lane);
        if (o.y + 28 >= 232 && o.y <= 262 && Math.abs(ox - carPx) < 42) {
          if (v.flash <= 0) {
            v.score = Math.max(0, v.score - 6);
            v.time = Math.max(0, v.time - 3);
            v.flash = 10;
            g.sfx('crash');
          }
          v.obstacles.splice(i, 1);
          continue;
        }
        if (o.y > 272) {
          v.score += 8;
          g.sfx('pass');
          v.obstacles.splice(i, 1);
        }
      }
    },
    ghosts: function (f) {
      hudGhost(f, 'СЧЁТ', 'ВРЕМЯ', 'АВТОСЛАЛОМ', 2);
      // Road bed and lane dividers (fixed LCD segments).
      f.rect(60, 54, 360, 220, { stroke: true, lw: 3 });
      f.line(150, 54, 150, 274, 1.5);
      f.line(240, 54, 240, 274, 1.5);
      f.line(330, 54, 330, 274, 1.5);
      // Horizon / roadside posts.
      f.line(52, 54, 60, 54, 2); f.line(420, 54, 428, 54, 2);
      f.line(52, 274, 60, 274, 2); f.line(420, 274, 428, 274, 2);
      // Speed indicator bars under the center label.
      for (var i = 0; i < 4; i++) f.rect(211 + i * 11, 36, 8, 4, { rx: 2 });
      // Car silhouette at the bottom centre.
      f.rrect(240 - 23, 232, 46, 28, 7, { stroke: true, lw: 2 });
      f.rrect(240 - 13, 237, 26, 10, 3, { stroke: true, lw: 2 });
    },
    render: function (f, g) {
      var v = g.vars;
      hudLit(f, v.score, Math.max(0, Math.ceil(v.time)), 2);
      // Speed bars.
      var bars = clamp(Math.round(v.speed * 2), 1, 4);
      for (var i = 0; i < bars; i++) f.rect(211 + i * 11, 36, 8, 4, { rx: 2 });
      // Scrolling lane dashes.
      for (var lx = 0; lx < 3; lx++) {
        var x = 150 + lx * 90;
        for (var k = 0; k < 7; k++) {
          var y = 54 + ((v.dist + k * 34) % 220);
          if (y < 262) f.line(x, y, x, Math.min(270, y + 13), 3);
        }
      }
      // Oncoming cars.
      for (var oi = 0; oi < v.obstacles.length; oi++) {
        var o = v.obstacles[oi], ox = lanePx(o.lane);
        f.rrect(ox - 22, o.y, 44, 27, 7);
        f.rect(ox - 12, o.y + 5, 24, 7, { rx: 2 });
      }
      // Player car (outline body + filled cabin + wheels).
      var cx = lanePx(v.carX);
      f.rrect(cx - 23, 232, 46, 28, 7, { stroke: true, lw: 3 });
      f.rrect(cx - 13, 237, 26, 10, 3);
      f.rect(cx - 23, 236, 5, 9); f.rect(cx + 18, 236, 5, 9);
      if (v.flash > 0) spark(f, cx, 244, 34);
    }
  });

  /* ====================================================================== *
   *  2. НУ, ПОГОДИ! (ИМ-02, оригинальная LCD-механика «лови яйца»)
   * ====================================================================== */
  function drawEgg(f, cx, y, gold) {
    if (gold) {
      f.ellipse(cx, y, 15, 18, { stroke: true, lw: 2.5 });
      f.ellipse(cx, y, 9, 12, { stroke: true, lw: 3 });
    } else {
      f.ellipse(cx, y, 10, 13, { stroke: true, lw: 3 });
      f.circle(cx, y + 1, 2.5);
    }
  }
  function drawCatcher(f, cx) {
    f.rect(cx - 36, 230, 72, 8, { rx: 3 });
    f.poly([[cx - 32, 240], [cx + 32, 240], [cx + 23, 268], [cx - 23, 268]]);
    f.line(cx - 35, 232, cx - 43, 216, 2.5);
    f.line(cx + 35, 232, cx + 43, 216, 2.5);
    f.circle(cx - 22, 270, 4); f.circle(cx + 22, 270, 4);
  }
  E.registerCartridge({
    id: 'nu-pogodi',
    title: 'Ну, погоди!',
    label: 'НУ, ПОГОДИ!',
    tag: 'ИМ-02 · оригинальная LCD-механика',
    hint: 'Лови яйца корзиной: ←/→ двигай корзину, золотое яйцо даёт +30. Три промаха — игра окончена.',
    tickMs: 50,
    controls: ['left', 'right'],
    sounds: ['start', 'catch', 'bonus', 'miss', 'over'],
    lcd: { bg: '#aebda6', ink: '#17231b', ghost: 'rgba(23,35,27,0.16)' },
    vars: { score: 0, misses: 0, time: 60, px: 1.5, eggs: [], spawnIn: 14, speed: 1, flash: 0, missFlash: 0, lastMissLane: -1 },
    step: function (g, tickMs) {
      var dt = tickMs / 1000, v = g.vars;
      v.time -= dt;
      if (v.time <= 0) { v.time = 0; g.end(); return; }
      if (g.input.left) v.px -= 7 * dt;
      if (g.input.right) v.px += 7 * dt;
      v.px = clamp(v.px, 0, 3);
      if (v.flash > 0) v.flash -= 1;
      if (v.missFlash > 0) v.missFlash -= 1;
      v.speed = 1 + Math.min(1.5, Math.floor(v.score / 60) * 0.18);
      v.spawnIn -= 1;
      if (v.spawnIn <= 0) {
        var lane = Math.floor(g.rand() * 4);
        v.eggs.push({ lane: lane, y: 58, type: g.rand() < 0.14 ? 'gold' : 'egg' });
        v.spawnIn = Math.max(7, Math.round(15 - v.speed * 3.2));
      }
      var catchPx = lanePx(v.px), fall = 2.6 + v.speed * 1.9;
      for (var i = v.eggs.length - 1; i >= 0; i--) {
        var e = v.eggs[i];
        e.y += fall;
        if (e.y >= 240) {
          var ex = lanePx(e.lane);
          if (Math.abs(ex - catchPx) <= 48) {
            v.score += e.type === 'gold' ? 30 : 10;
            v.flash = 5;
            g.sfx(e.type === 'gold' ? 'bonus' : 'catch');
          } else {
            v.misses += 1;
            v.missFlash = 6;
            v.lastMissLane = e.lane;
            g.sfx('miss');
            v.eggs.splice(i, 1);
            if (v.misses >= 3) { g.end(); return; }
            continue;
          }
          v.eggs.splice(i, 1);
        }
      }
    },
    ghosts: function (f) {
      hudGhost(f, 'СЧЁТ', 'ПРОМАХИ', 'ЯЙЦА', 1);
      // Lane guides and feed chutes.
      for (var i = 0; i < 4; i++) {
        var x = LANES[i];
        f.line(x, 62, x, 270, 1.2);
        f.line(x - 22, 58, x - 12, 74, 1.5);
        f.line(x + 22, 58, x + 12, 74, 1.5);
      }
      // Ghost eggs at the top and cart at the bottom centre.
      f.ellipse(LANES[0], 96, 10, 13, { stroke: true, lw: 1.5 });
      f.ellipse(LANES[3], 96, 10, 13, { stroke: true, lw: 1.5 });
      f.rrect(240 - 34, 230, 68, 8, 3, { stroke: true, lw: 1.5 });
      f.poly([[240 - 30, 242], [240 + 30, 242], [240 + 22, 266], [240 - 22, 266]], { stroke: true, lw: 1.5 });
    },
    render: function (f, g) {
      var v = g.vars;
      hudLit(f, v.score, v.misses, 1);
      // Lane markers as short ticks (keeps the LCD look airy).
      for (var i = 0; i < 4; i++) {
        for (var y = 82; y < 226; y += 36) f.line(LANES[i], y, LANES[i], y + 9, 1.5);
      }
      for (var ei = 0; ei < v.eggs.length; ei++) {
        var e = v.eggs[ei];
        drawEgg(f, lanePx(e.lane), Math.min(e.y, 232), e.type === 'gold');
      }
      var cx = lanePx(v.px);
      drawCatcher(f, cx);
      if (v.flash > 0) spark(f, cx, 226, 26);
      if (v.missFlash > 0 && v.lastMissLane >= 0) crossAt(f, lanePx(v.lastMissLane), 258, 9);
    }
  });

  /* ====================================================================== *
   *  3. ВЕСЁЛЫЙ ПОВАР
   * ====================================================================== */
  function drawFood(f, cx, y, type) {
    if (type === 'bun') {
      f.rrect(cx - 11, y - 8, 22, 16, 7);
      f.line(cx - 6, y - 3, cx + 6, y - 3, 2);
    } else if (type === 'tomato') {
      f.circle(cx, y + 1, 9);
      f.line(cx, y - 8, cx + 3, y - 14, 2.5);
    } else if (type === 'egg') {
      f.ellipse(cx, y, 8, 11, { stroke: true, lw: 3 });
    } else {
      // coal: diamond with a cross
      f.poly([[cx, y - 11], [cx + 10, y], [cx, y + 11], [cx - 10, y]]);
      f.line(cx - 4, y, cx + 4, y, 2);
    }
  }
  function drawChef(f, cx) {
    // pan + handle (food lands at y=238)
    f.ellipse(cx, 238, 46, 7);
    f.line(cx + 40, 238, cx + 66, 231, 4);
    // chef silhouette
    f.rrect(cx - 15, 222, 30, 28, 6);
    f.circle(cx - 2, 209, 11);
    f.rrect(cx - 15, 193, 25, 8, 3);
    f.circle(cx - 2, 190, 11);
    f.circle(cx - 12, 194, 7); f.circle(cx + 8, 194, 7);
    f.line(cx - 12, 228, cx - 26, 238, 3);
  }
  E.registerCartridge({
    id: 'vesely-povar',
    title: 'Весёлый повар',
    label: 'ВЕСЁЛЫЙ ПОВАР',
    tag: 'Электроника · кухня',
    hint: 'Лови в сковороду булочки, помидоры и яйца, уворачивайся от угля. Три попадания угля — конец игры.',
    tickMs: 50,
    controls: ['left', 'right'],
    sounds: ['start', 'catch', 'burn', 'over'],
    lcd: { bg: '#b3bfa9', ink: '#1a241c', ghost: 'rgba(26,36,28,0.16)' },
    vars: { score: 0, lives: 3, time: 60, px: 1.5, items: [], spawnIn: 15, speed: 1, flash: 0, hitFlash: 0, lastHitLane: -1 },
    step: function (g, tickMs) {
      var dt = tickMs / 1000, v = g.vars;
      v.time -= dt;
      if (v.time <= 0) { v.time = 0; g.end(); return; }
      if (g.input.left) v.px -= 7 * dt;
      if (g.input.right) v.px += 7 * dt;
      v.px = clamp(v.px, 0, 3);
      if (v.flash > 0) v.flash -= 1;
      if (v.hitFlash > 0) v.hitFlash -= 1;
      v.speed = 1 + Math.min(1.4, Math.floor(v.score / 80) * 0.18);
      v.spawnIn -= 1;
      if (v.spawnIn <= 0) {
        var lane = Math.floor(g.rand() * 4), r = g.rand();
        var type = r < 0.62 ? 'bun' : (r < 0.82 ? 'tomato' : (r < 0.92 ? 'egg' : 'coal'));
        v.items.push({ lane: lane, y: 58, type: type });
        v.spawnIn = Math.max(8, Math.round(16 - v.speed * 3));
      }
      var panPx = lanePx(v.px), fall = 2.7 + v.speed * 1.8;
      for (var i = v.items.length - 1; i >= 0; i--) {
        var it = v.items[i];
        it.y += fall;
        if (it.y >= 238) {
          var ix = lanePx(it.lane);
          if (Math.abs(ix - panPx) <= 50) {
            if (it.type === 'coal') {
              v.lives -= 1; v.hitFlash = 8; v.lastHitLane = it.lane;
              g.sfx('burn');
              v.items.splice(i, 1);
              if (v.lives <= 0) { g.end(); return; }
              continue;
            }
            v.score += it.type === 'egg' ? 15 : 10;
            v.flash = 5;
            g.sfx('catch');
          }
          v.items.splice(i, 1);
        }
      }
    },
    ghosts: function (f) {
      hudGhost(f, 'СЧЁТ', 'ВРЕМЯ', 'ПОВАР', 2);
      livesIcons(f, 3, true);
      // Kitchen counter and stove rings.
      f.line(40, 270, 440, 270, 2);
      f.ellipse(150, 264, 26, 5, { stroke: true, lw: 1.5 });
      f.ellipse(330, 264, 26, 5, { stroke: true, lw: 1.5 });
      // Ghost chef + pan at the centre.
      f.ellipse(240, 238, 46, 7, { stroke: true, lw: 1.5 });
      f.rrect(240 - 15, 222, 30, 28, 6, { stroke: true, lw: 1.5 });
      f.circle(238, 209, 11, { stroke: true, lw: 1.5 });
      f.circle(238, 190, 11, { stroke: true, lw: 1.5 });
    },
    render: function (f, g) {
      var v = g.vars;
      hudLit(f, v.score, Math.max(0, Math.ceil(v.time)), 2);
      livesIcons(f, v.lives, false);
      for (var i = 0; i < v.items.length; i++) {
        var it = v.items[i];
        drawFood(f, lanePx(it.lane), Math.min(it.y, 234), it.type);
      }
      var cx = lanePx(v.px);
      drawChef(f, cx);
      if (v.flash > 0) spark(f, cx + 8, 224, 26);
      if (v.hitFlash > 0 && v.lastHitLane >= 0) crossAt(f, lanePx(v.lastHitLane), 258, 9);
    }
  });

  /* ====================================================================== *
   *  4. ТАЙНЫ ОКЕАНА
   * ====================================================================== */
  function drawSeaItem(f, cx, y, type) {
    if (type === 'pearl') {
      f.circle(cx, y, 8, { stroke: true, lw: 3 });
      f.circle(cx, y, 3);
    } else if (type === 'chest') {
      f.rrect(cx - 12, y - 9, 24, 18, 3);
      f.line(cx - 12, y - 2, cx + 12, y - 2, 2);
      f.circle(cx, y + 2, 2.5);
    } else {
      // jellyfish: dome + three wavy tentacles
      f.ellipse(cx, y - 2, 11, 8);
      for (var t = -1; t <= 1; t++) {
        var tx = cx + t * 7;
        f.poly([[tx, y + 6], [tx - 2, y + 11], [tx + 2, y + 16], [tx - 1, y + 21]], { stroke: true, lw: 2 });
      }
    }
  }
  function drawDiver(f, cx) {
    f.rrect(cx - 20, 226, 12, 26, 4);
    f.rrect(cx - 10, 228, 28, 22, 8);
    f.circle(cx + 14, 222, 10);
    f.line(cx + 24, 222, cx + 34, 222, 3);
    f.poly([[cx - 8, 250], [cx + 4, 250], [cx - 16, 268], [cx - 24, 262]]);
    f.poly([[cx + 8, 250], [cx + 20, 250], [cx + 30, 268], [cx + 22, 264]]);
  }
  E.registerCartridge({
    id: 'tainy-okeana',
    title: 'Тайны океана',
    label: 'ТАЙНЫ ОКЕАНА',
    tag: 'Электроника · океан',
    hint: 'Собирай жемчуг и сундуки, уклоняйся от медуз. Три столкновения с медузами — погружение окончено.',
    tickMs: 50,
    controls: ['left', 'right'],
    sounds: ['start', 'pearl', 'chest', 'hit', 'over'],
    lcd: { bg: '#9db8bd', ink: '#102630', ghost: 'rgba(16,38,48,0.17)' },
    vars: { score: 0, lives: 3, time: 60, px: 1.5, items: [], spawnIn: 16, speed: 1, flash: 0, hitFlash: 0, lastHitLane: -1 },
    step: function (g, tickMs) {
      var dt = tickMs / 1000, v = g.vars;
      v.time -= dt;
      if (v.time <= 0) { v.time = 0; g.end(); return; }
      if (g.input.left) v.px -= 7 * dt;
      if (g.input.right) v.px += 7 * dt;
      v.px = clamp(v.px, 0, 3);
      if (v.flash > 0) v.flash -= 1;
      if (v.hitFlash > 0) v.hitFlash -= 1;
      v.speed = 1 + Math.min(1.4, Math.floor(v.score / 80) * 0.18);
      v.spawnIn -= 1;
      if (v.spawnIn <= 0) {
        var lane = Math.floor(g.rand() * 4), r = g.rand();
        var type = r < 0.68 ? 'pearl' : (r < 0.80 ? 'chest' : 'jelly');
        v.items.push({ lane: lane, y: 58, type: type });
        v.spawnIn = Math.max(8, Math.round(16 - v.speed * 3));
      }
      var diverPx = lanePx(v.px), fall = 2.5 + v.speed * 1.7;
      for (var i = v.items.length - 1; i >= 0; i--) {
        var it = v.items[i];
        it.y += fall;
        if (it.y >= 238) {
          var ix = lanePx(it.lane);
          if (Math.abs(ix - diverPx) <= 48) {
            if (it.type === 'jelly') {
              v.lives -= 1; v.hitFlash = 8; v.lastHitLane = it.lane;
              g.sfx('hit');
              v.items.splice(i, 1);
              if (v.lives <= 0) { g.end(); return; }
              continue;
            }
            v.score += it.type === 'chest' ? 30 : 10;
            v.flash = 5;
            g.sfx(it.type === 'chest' ? 'chest' : 'pearl');
          }
          v.items.splice(i, 1);
        }
      }
    },
    ghosts: function (f) {
      hudGhost(f, 'СЧЁТ', 'ВРЕМЯ', 'ОКЕАН', 2);
      livesIcons(f, 3, true);
      // Waterline at the top and the seabed at the bottom.
      f.line(40, 58, 440, 58, 1.5);
      var pts = [];
      for (var x = 40; x <= 440; x += 20) pts.push([x, 268 + Math.round(Math.sin(x * 0.09) * 4)]);
      f.poly(pts, { stroke: true, lw: 2, close: false });
      // Seaweed stems.
      for (var k = 0; k < 3; k++) {
        var sx = 58 + k * 16;
        f.poly([[sx, 266], [sx - 5, 248], [sx + 4, 232], [sx - 2, 216]], { stroke: true, lw: 1.5 });
      }
      // Ghost octopus on the right and diver in the centre.
      f.ellipse(444, 146, 19, 23, { stroke: true, lw: 1.5 });
      for (var t = 0; t < 4; t++) {
        var ty = 166 + t * 4, tx = 432 + t * 9;
        f.poly([[tx, ty], [tx - 7, ty + 14], [tx + 4, ty + 28], [tx - 4, ty + 42]], { stroke: true, lw: 1.5 });
      }
      f.rrect(240 - 10, 228, 28, 22, 8, { stroke: true, lw: 1.5 });
      f.circle(254, 222, 10, { stroke: true, lw: 1.5 });
    },
    render: function (f, g) {
      var v = g.vars, ticks = g.ticks;
      hudLit(f, v.score, Math.max(0, Math.ceil(v.time)), 2);
      livesIcons(f, v.lives, false);
      // Rising bubbles for underwater motion.
      for (var b = 0; b < 6; b++) {
        var bx = 68 + ((b * 67 + Math.floor(ticks * 0.45)) % 300);
        var by = 258 - ((ticks * 1.5 + b * 43) % 180);
        f.circle(bx, by, 2 + (b % 2) * 1.5, { stroke: true, lw: 1.5 });
      }
      // Octopus (animated tentacle tips).
      f.ellipse(444, 146, 19, 23);
      f.circle(436, 142, 3); f.circle(452, 142, 3);
      for (var t = 0; t < 4; t++) {
        var ty = 166 + t * 4, tx = 432 + t * 9;
        var wob = Math.round(Math.sin(ticks * 0.12 + t) * 4);
        f.poly([[tx, ty], [tx - 7 + wob, ty + 14], [tx + 4 - wob, ty + 28], [tx - 4 + wob, ty + 42]], { stroke: true, lw: 3 });
      }
      for (var i = 0; i < v.items.length; i++) {
        var it = v.items[i];
        drawSeaItem(f, lanePx(it.lane), Math.min(it.y, 232), it.type);
      }
      var cx = lanePx(v.px);
      drawDiver(f, cx);
      if (v.flash > 0) spark(f, cx + 6, 226, 26);
      if (v.hitFlash > 0 && v.lastHitLane >= 0) crossAt(f, lanePx(v.lastHitLane), 258, 9);
    }
  });
})();
