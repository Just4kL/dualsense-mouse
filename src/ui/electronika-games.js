/* ==========================================================================
 *  Электроника СССР — game cartridges (original vector LCD interpretations)
 *
 *  RC9.5: richer LCD artwork and animation while keeping the compact cartridge
 *  format and original vector drawings (no copied film sprites or melodies):
 *    • Автослалом     — rally road, roadside posts, cars/trucks/cones, skid marks
 *    • Ну, погоди!    — hen on the roost, wolf with basket, cracked-egg misses
 *    • Весёлый повар  — chef at the stove, steam, detailed food and coal
 *    • Тайны океана   — diver with bubbles, reef, octopus, shells, pearls, chest
 *  Sounds remain events through g.sfx(name) for the upcoming dsm-audio
 *  integration (no WebAudio / no audio files inside the game screen).
 * ========================================================================== */
(function () {
  'use strict';
  var E = window.Electronika;
  if (!E) return;
  var LANES = [105, 195, 285, 375];
  var clamp = function (v, a, b) { return v < a ? a : (v > b ? b : v); };
  function lanePx(v) { return 105 + 90 * v; }
  function round(v) { return Math.round(v); }
  function wave(f, x0, x1, y, amp, phase, lw) {
    var pts = [];
    for (var x = x0; x <= x1; x += 10) pts.push([x, y + Math.sin(x * 0.11 + phase) * amp]);
    f.poly(pts, { stroke: true, lw: lw || 2, close: false });
  }

  function hudGhost(f, leftLabel, rightLabel, centerLabel, rightCount) {
    f.text(leftLabel, 16, 12, 11);
    f.text(rightLabel, 464, 12, 11, { align: 'right' });
    if (centerLabel) f.text(centerLabel, 240, 12, 11, { align: 'center' });
    f.line(10, 46, 470, 46, 1.2);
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
      var cx = 222 + i * 18;
      if (ghost) {
        f.circle(cx, 31, 5, { stroke: true, lw: 2 });
      } else if (i < lives) {
        f.circle(cx, 31, 5);
        f.circle(cx - 1.5, 30, 1.4, { stroke: true, lw: 1 });
      }
    }
  }
  function spark(f, cx, cy, r, rays) {
    var n = rays || 8;
    for (var i = 0; i < n; i++) {
      var a = i * Math.PI * 2 / n + 0.2;
      var inner = (i % 2 === 0) ? r * 0.42 : r * 0.55;
      f.line(cx + Math.cos(a) * inner, cy + Math.sin(a) * inner, cx + Math.cos(a) * r, cy + Math.sin(a) * r, 2.4);
    }
    f.circle(cx, cy, Math.max(2, r * 0.14), { stroke: true, lw: 2 });
  }
  function crossAt(f, cx, cy, r) {
    f.line(cx - r, cy - r, cx + r, cy + r, 3);
    f.line(cx + r, cy - r, cx - r, cy + r, 3);
  }
  function smokePuff(f, cx, cy, r, phase) {
    for (var i = 0; i < 3; i++) {
      var ox = Math.sin(phase + i * 1.3) * r * 0.45;
      var oy = -i * r * 0.7;
      f.circle(cx + ox, cy + oy, r * (0.55 - i * 0.08), { stroke: true, lw: 2 });
    }
  }
  function drawWheel(f, cx, cy, r) {
    f.circle(cx, cy, r, { stroke: true, lw: 2.4 });
    f.circle(cx, cy, Math.max(1.4, r * 0.36));
  }
  function drawCar(f, cx, y, o) {
    // Detailed top-down-ish car: body, cabin, glass, wheels, lights, stripe.
    o = o || {};
    var w = o.w || 44, h = o.h || 28, solid = !!o.solid;
    var x = cx - w / 2;
    if (solid) {
      f.rrect(x + 2, y + 3, w - 4, h - 4, 7);
      f.rrect(x + w * 0.18, y + h * 0.2, w * 0.64, h * 0.34, 3, { stroke: true, lw: 2.6 });
      f.rect(x + 3, y + h * 0.22, 4, 8); f.rect(x + w - 7, y + h * 0.22, 4, 8);
      f.line(cx, y + 4, cx, y + h - 4, 1.8);
      f.circle(cx, y + h - 2, 2.2, { stroke: true, lw: 1.8 });
      f.circle(cx, y + 2, 2.2, { stroke: true, lw: 1.8 });
    } else {
      f.rrect(x, y, w, h, 7, { stroke: true, lw: 2.6 });
      f.rrect(cx - w * 0.27, y + 4, w * 0.54, h * 0.36, 3, { stroke: true, lw: 2 });
      f.line(cx - w * 0.27, y + 4 + h * 0.36, cx + w * 0.27, y + 4 + h * 0.36, 1.8);
      f.rect(x + 3, y + 3, 4, 6); f.rect(x + w - 7, y + 3, 4, 6);
      f.rect(x + 3, y + h - 9, 4, 6); f.rect(x + w - 7, y + h - 9, 4, 6);
      f.circle(x + w * 0.26, y + h - 2, 2.4); f.circle(x + w * 0.74, y + h - 2, 2.4);
      f.line(x + 6, y + 2, x + 14, y + 2, 2); f.line(x + w - 14, y + 2, x + w - 6, y + 2, 2);
    }
  }

  /* ====================================================================== *
   *  1. АВТОСЛАЛОМ (ИМ-23)
   * ====================================================================== */
  E.registerCartridge({
    id: 'avtoslalom',
    title: 'Автослалом',
    label: 'АВТОСЛАЛОМ',
    tag: 'ИМ-23 · 1985',
    hint: 'Держи дорогу: ←/→ или D-pad/стик перестраивайся между полосами, объезжай машины, грузовики и конусы, продержись 45 секунд.',
    tickMs: 50,
    controls: ['left', 'right'],
    sounds: ['start', 'pass', 'crash', 'over'],
    lcd: { bg: '#aebda6', ink: '#17231b', ghost: 'rgba(23,35,27,0.16)' },
    vars: { score: 0, time: 45, carX: 1.5, speed: 1, dist: 0, spawnIn: 14, obstacles: [], flash: 0, tilt: 0, passFlash: 0 },
    step: function (g, tickMs) {
      var dt = tickMs / 1000, v = g.vars;
      v.time -= dt;
      if (v.time <= 0) { v.time = 0; g.end(); return; }
      var steer = 0;
      if (g.input.left) { v.carX -= 5.2 * dt; steer = -1; }
      if (g.input.right) { v.carX += 5.2 * dt; steer = 1; }
      v.carX = clamp(v.carX, 0, 3);
      v.tilt = v.tilt + (steer * 0.9 - v.tilt) * 0.25;
      if (v.flash > 0) v.flash -= 1;
      if (v.passFlash > 0) v.passFlash -= 1;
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
            if (v.obstacles[oi].lane === lane && v.obstacles[oi].y < 140) { busy = true; break; }
          }
          if (!busy) break;
        }
        var r = g.rand();
        var type = r < 0.16 ? 'truck' : (r < 0.30 ? 'cone' : 'car');
        v.obstacles.push({ lane: lane, y: 62, type: type, wob: g.rand() * 6.28 });
        v.spawnIn = Math.max(7, Math.round(15 - v.speed * 3));
      }
      var carPx = lanePx(v.carX);
      var fall = 2.6 + v.speed * 1.8;
      for (var i = v.obstacles.length - 1; i >= 0; i--) {
        var o = v.obstacles[i];
        o.y += fall;
        var ox = lanePx(o.lane);
        var hitR = o.type === 'truck' ? 50 : (o.type === 'cone' ? 26 : 40);
        if (o.y + 28 >= 232 && o.y <= 262 && Math.abs(ox - carPx) < hitR) {
          if (v.flash <= 0) {
            v.score = Math.max(0, v.score - (o.type === 'truck' ? 10 : 6));
            v.time = Math.max(0, v.time - 3);
            v.flash = 10;
            g.sfx('crash');
          }
          v.obstacles.splice(i, 1);
          continue;
        }
        if (o.y > 272) {
          v.score += o.type === 'truck' ? 14 : (o.type === 'cone' ? 5 : 8);
          v.passFlash = 4;
          g.sfx('pass');
          v.obstacles.splice(i, 1);
        }
      }
    },
    ghosts: function (f) {
      hudGhost(f, 'СЧЁТ', 'ВРЕМЯ', 'АВТОСЛАЛОМ', 2);
      // Road frame, shoulder lines, lane dividers and kerb posts.
      f.rrect(60, 54, 360, 220, 4, { stroke: true, lw: 3 });
      f.rrect(65, 59, 350, 210, 2, { stroke: true, lw: 1.2 });
      f.line(150, 54, 150, 274, 1.2);
      f.line(240, 54, 240, 274, 1.2);
      f.line(330, 54, 330, 274, 1.2);
      for (var y = 70; y < 270; y += 34) {
        f.line(44, y, 56, y, 2); f.line(424, y, 436, y, 2);
      }
      // Distant hills/horizon and clouds above the road.
      f.poly([[60, 54], [94, 44], [128, 54]], { stroke: true, lw: 1.5, close: false });
      f.poly([[352, 54], [386, 45], [420, 54]], { stroke: true, lw: 1.5, close: false });
      f.ellipse(112, 38, 12, 4, { stroke: true, lw: 1.2 });
      f.ellipse(366, 36, 14, 4, { stroke: true, lw: 1.2 });
      // Speedometer ghost bars.
      for (var i = 0; i < 5; i++) f.rrect(203 + i * 16, 38, 11, 5, 2, { stroke: true, lw: 1.2 });
      // Ghost player rally car.
      drawCar(f, 240, 232, { solid: false, w: 48, h: 30 });
      f.poly([[216, 262], [222, 256], [222, 262]], { stroke: true, lw: 1.2 });
      f.poly([[264, 262], [258, 256], [258, 262]], { stroke: true, lw: 1.2 });
    },
    render: function (f, g) {
      var v = g.vars, dist = v.dist;
      hudLit(f, v.score, Math.max(0, Math.ceil(v.time)), 2);
      // Speedometer bars (5 segments) and "speed" chevrons.
      var bars = clamp(Math.round(v.speed * 3), 1, 5);
      for (var i = 0; i < bars; i++) f.rrect(203 + i * 16, 38, 11, 5, 2);
      // Scrolling roadside posts and reflector dots.
      for (var pk = 0; pk < 6; pk++) {
        var py = 60 + ((dist * 0.9 + pk * 40) % 214);
        f.rrect(44, py, 5, 14, 2);
        f.rrect(431, py + 20 > 270 ? py - 20 : py + 20, 5, 14, 2);
        f.circle(50, py + 22 > 270 ? py - 6 : py + 22, 1.8);
        f.circle(430, py + 4, 1.8);
      }
      // Scrolling double lane dashes.
      for (var lx = 0; lx < 3; lx++) {
        var x = 150 + lx * 90;
        for (var k = 0; k < 7; k++) {
          var ly = 54 + ((dist + k * 34) % 224);
          if (ly < 260) {
            f.rrect(x - 1.5, ly, 3, 13, 1.5);
            f.rrect(x - 1.5, ly + 17, 3, 5, 1.5);
          }
        }
      }
      // Oncoming traffic: cars, trucks and cones.
      for (var oi = 0; oi < v.obstacles.length; oi++) {
        var o = v.obstacles[oi], ox = lanePx(o.lane);
        if (o.type === 'truck') {
          f.rrect(ox - 27, o.y, 54, 32, 5);
          f.poly([[ox - 23, o.y + 4], [ox - 10, o.y + 4], [ox - 10, o.y + 13], [ox - 23, o.y + 13]]);
          f.rect(ox - 9, o.y + 4, 34, 14, { rx: 2 });
          f.line(ox - 8, o.y + 11, ox + 24, o.y + 11, 2.4);
          f.rect(ox - 25, o.y + 28, 7, 5); f.rect(ox + 18, o.y + 28, 7, 5);
          f.rect(ox - 25, o.y - 3, 7, 5); f.rect(ox + 18, o.y - 3, 7, 5);
        } else if (o.type === 'cone') {
          var wob = Math.sin(g.ticks * 0.2 + o.wob) * 2;
          f.poly([[ox + wob, o.y + 2], [ox + 12, o.y + 28], [ox - 12, o.y + 28]]);
          f.line(ox - 7 + wob * 0.6, o.y + 18, ox + 8 + wob * 0.6, o.y + 18, 2.6);
          f.rect(ox - 16, o.y + 26, 32, 4, { rx: 1.5 });
        } else {
          drawCar(f, ox, o.y, { solid: true, w: 44, h: 28 });
        }
      }
      // Player rally car with lean, wheels, spoiler, headlights and skid marks.
      var cx = lanePx(v.carX) + v.tilt * 5;
      var cy = 232;
      var tilt = v.tilt;
      // skid marks when steering
      if (Math.abs(tilt) > 0.25) {
        var sx = lanePx(v.carX);
        f.line(sx - 15, 266, sx - 11, 276, 2);
        f.line(sx + 15, 266, sx + 11, 276, 2);
      }
      // headlight beams
      f.line(cx - 16, cy + 1, cx - 22 + tilt * 4, cy - 16, 1.8);
      f.line(cx + 16, cy + 1, cx + 22 + tilt * 4, cy - 16, 1.8);
      // body + cabin + windows + racing stripe
      f.rrect(cx - 23, cy, 46, 29, 8);
      f.rrect(cx - 14, cy + 3, 28, 11, 4, { stroke: true, lw: 2.6 });
      f.line(cx, cy + 4, cx, cy + 13, 2);
      f.line(cx - 4, cy + 15, cx - 4, cy + 27, 2);
      f.line(cx + 4, cy + 15, cx + 4, cy + 27, 2);
      f.rrect(cx - 17, cy - 4, 34, 5, 2);
      f.rect(cx - 26, cy + 6, 5, 8, { rx: 2 }); f.rect(cx + 21, cy + 6, 5, 8, { rx: 2 });
      f.rect(cx - 27, cy + 21, 6, 9, { rx: 2 }); f.rect(cx + 21, cy + 21, 6, 9, { rx: 2 });
      f.circle(cx - 13, cy + 2, 2.4); f.circle(cx + 13, cy + 2, 2.4);
      if (v.flash > 0) {
        spark(f, cx, cy + 12, 38, 10);
        smokePuff(f, cx - 26, cy - 18, 8, g.ticks * 0.1);
      }
      if (v.passFlash > 0) {
        f.text('+', 240, 224, 20, { align: 'center', weight: 800 });
        spark(f, 240, 250, 22, 6);
      }
    }
  });

  /* ====================================================================== *
   *  2. НУ, ПОГОДИ! (ИМ-02, оригинальная LCD-механика «лови яйца»)
   * ====================================================================== */
  function drawEgg(f, cx, y, type, rot) {
    if (type === 'gold') {
      f.ellipse(cx, y, 13, 17, { stroke: true, lw: 2.8 });
      f.ellipse(cx, y, 8, 11, { stroke: true, lw: 2.2 });
      f.line(cx - 6, y - 10, cx - 6, y - 3, 2);
      spark(f, cx, y, 19, 4);
    } else {
      f.ellipse(cx, y, 10.5, 14, { stroke: true, lw: 2.8 });
      f.ellipse(cx - 2.5, y - 3, 3.6, 5.2, { stroke: true, lw: 1.6 });
      f.circle(cx + 2, y + 2, 2.2, { stroke: true, lw: 1.6 });
      if (rot) {
        f.line(cx - 5, y + 7, cx - 1, y + 3, 1.8);
        f.line(cx + 1, y + 9, cx + 5, y + 4, 1.8);
      }
    }
  }
  function drawHen(f, cx, y, flap) {
    // Hen on a nest at the top of the chute.
    f.ellipse(cx, y, 20, 13, { stroke: true, lw: 2.6 });
    f.circle(cx + 13, y - 9, 8, { stroke: true, lw: 2.4 });
    f.poly([[cx + 18, y - 10], [cx + 26, y - 7], [cx + 18, y - 5]]);
    f.circle(cx + 15, y - 12, 2);
    f.poly([[cx + 10, y - 17], [cx + 12, y - 22], [cx + 15, y - 17]]);
    f.poly([[cx - 8, y - 2], [cx - 4, y - 15 + flap], [cx + 3, y - 11 + flap], [cx - 1, y + 1]], { stroke: true, lw: 2 });
    f.poly([[cx - 19, y - 3], [cx - 29, y - 9], [cx - 21, y + 2]]);
    // Nest twigs
    f.ellipse(cx, y + 10, 24, 6, { stroke: true, lw: 2 });
    f.line(cx - 20, y + 11, cx - 12, y + 14, 1.8);
    f.line(cx + 12, y + 15, cx + 21, y + 11, 1.8);
  }
  function drawWolf(f, cx, happy) {
    // Wolf with basket (the catcher) — original vector character.
    var by = 230;
    // basket
    f.rrect(cx - 36, by, 72, 7, 3);
    f.poly([[cx - 33, by + 8], [cx + 33, by + 8], [cx + 24, by + 34], [cx - 24, by + 34]]);
    f.line(cx - 27, by + 17, cx + 27, by + 17, 2.2);
    f.line(cx - 23, by + 26, cx + 23, by + 26, 2.2);
    f.line(cx - 14, by + 10, cx - 18, by + 32, 2);
    f.line(cx + 14, by + 10, cx + 18, by + 32, 2);
    // paws + tail
    f.circle(cx - 18, by + 36, 4); f.circle(cx + 18, by + 36, 4);
    f.poly([[cx - 34, by + 16], [cx - 49, by + 9], [cx - 42, by + 22]]);
    // head behind basket rim
    f.ellipse(cx, by - 15, 22, 17, { stroke: true, lw: 2.8 });
    f.poly([[cx - 19, by - 23], [cx - 25, by - 38], [cx - 9, by - 29]]);
    f.poly([[cx + 19, by - 23], [cx + 25, by - 38], [cx + 9, by - 29]]);
    f.ellipse(cx, by - 8, 12, 8, { stroke: true, lw: 2.2 });
    f.circle(cx, by - 13, 3.4);
    if (happy) {
      f.line(cx - 12, by - 20, cx - 8, by - 17, 2.2); f.line(cx - 8, by - 20, cx - 12, by - 17, 2.2);
      f.line(cx + 8, by - 20, cx + 12, by - 17, 2.2); f.line(cx + 12, by - 20, cx + 8, by - 17, 2.2);
    } else {
      f.circle(cx - 10, by - 19, 2.4); f.circle(cx + 10, by - 19, 2.4);
      f.line(cx - 13, by - 24, cx - 6, by - 22, 2); f.line(cx + 13, by - 24, cx + 6, by - 22, 2);
    }
    f.line(cx - 3, by - 3, cx + 3, by - 3, 2);
  }
  E.registerCartridge({
    id: 'nu-pogodi',
    title: 'Ну, погоди!',
    label: 'НУ, ПОГОДИ!',
    tag: 'ИМ-02 · оригинальная LCD-механика',
    hint: 'Лови яйца корзиной: ←/→ или D-pad/стик двигай корзину, золотое яйцо даёт +30. Три промаха — игра окончена.',
    tickMs: 50,
    controls: ['left', 'right'],
    sounds: ['start', 'catch', 'bonus', 'miss', 'over'],
    lcd: { bg: '#aebda6', ink: '#17231b', ghost: 'rgba(23,35,27,0.16)' },
    vars: { score: 0, misses: 0, time: 60, px: 1.5, eggs: [], spawnIn: 14, speed: 1, flash: 0, missFlash: 0, lastMissLane: -1, chickX: 1.5, chickDir: 1 },
    step: function (g, tickMs) {
      var dt = tickMs / 1000, v = g.vars;
      v.time -= dt;
      if (v.time <= 0) { v.time = 0; g.end(); return; }
      if (g.input.left) v.px -= 7 * dt;
      if (g.input.right) v.px += 7 * dt;
      v.px = clamp(v.px, 0, 3);
      // Hen wanders slowly over the nests.
      v.chickX += v.chickDir * 0.55 * dt;
      if (v.chickX > 3) { v.chickX = 3; v.chickDir = -1; }
      if (v.chickX < 0) { v.chickX = 0; v.chickDir = 1; }
      if (v.flash > 0) v.flash -= 1;
      if (v.missFlash > 0) v.missFlash -= 1;
      v.speed = 1 + Math.min(1.5, Math.floor(v.score / 60) * 0.18);
      v.spawnIn -= 1;
      if (v.spawnIn <= 0) {
        var lane = g.rand() < 0.6 ? clamp(Math.round(v.chickX), 0, 3) : Math.floor(g.rand() * 4);
        v.eggs.push({ lane: lane, y: 88, type: g.rand() < 0.14 ? 'gold' : 'egg' });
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
      hudGhost(f, 'СЧЁТ', 'ПРОМАХИ', 'НУ, ПОГОДИ!', 1);
      // 4 nesting chutes, roost beam and fence.
      f.line(40, 60, 440, 60, 2);
      for (var i = 0; i < 4; i++) {
        var x = LANES[i];
        f.line(x, 92, x, 270, 1.2);
        f.line(x - 24, 66, x - 14, 84, 1.8);
        f.line(x + 24, 66, x + 14, 84, 1.8);
        f.ellipse(x, 68, 20, 6, { stroke: true, lw: 1.4 });
      }
      // Fence posts at the bottom corners.
      for (var px = 48; px <= 432; px += 48) {
        f.line(px, 258, px, 274, 1.4);
        f.line(px, 264, px + 48, 264, 1.2);
      }
      // Ghost eggs and basket.
      f.ellipse(LANES[0], 110, 10, 14, { stroke: true, lw: 1.4 });
      f.ellipse(LANES[3], 110, 10, 14, { stroke: true, lw: 1.4 });
      f.rrect(240 - 34, 230, 68, 8, 3, { stroke: true, lw: 1.5 });
      f.poly([[240 - 30, 242], [240 + 30, 242], [240 + 22, 266], [240 - 22, 266]], { stroke: true, lw: 1.5 });
    },
    render: function (f, g) {
      var v = g.vars, ticks = g.ticks;
      hudLit(f, v.score, v.misses, 1);
      // Chute guide ticks.
      for (var i = 0; i < 4; i++) {
        for (var y = 112; y < 222; y += 28) f.line(LANES[i], y, LANES[i], y + 8, 1.6);
        f.poly([[LANES[i] - 5, 250], [LANES[i], 256], [LANES[i] + 5, 250]], { stroke: true, lw: 1.8, close: false });
      }
      // Hen near her current nest.
      drawHen(f, lanePx(v.chickX), 70, Math.sin(ticks * 0.35) * 3.5);
      // Falling eggs.
      for (var ei = 0; ei < v.eggs.length; ei++) {
        var e = v.eggs[ei];
        drawEgg(f, lanePx(e.lane), Math.min(e.y, 228), e.type, Math.floor(ticks / 3 + ei) % 2 === 0);
      }
      var cx = lanePx(v.px);
      drawWolf(f, cx, v.flash > 0);
      if (v.flash > 0) spark(f, cx, 222, 28, 8);
      if (v.missFlash > 0 && v.lastMissLane >= 0) {
        var mx = lanePx(v.lastMissLane);
        // cracked egg halves + cross
        f.poly([[mx - 15, 254], [mx - 6, 246], [mx - 2, 258], [mx - 11, 262]], { stroke: true, lw: 2 });
        f.poly([[mx + 5, 264], [mx + 9, 250], [mx + 17, 256], [mx + 12, 266]], { stroke: true, lw: 2 });
        crossAt(f, mx, 256, 8);
      }
    }
  });

  /* ====================================================================== *
   *  3. ВЕСЁЛЫЙ ПОВАР
   * ====================================================================== */
  function drawFood(f, cx, y, type, phase) {
    if (type === 'bun') {
      f.rrect(cx - 12, y - 8, 24, 17, 8);
      f.circle(cx - 5, y - 2, 1.3); f.circle(cx + 1, y - 4, 1.3); f.circle(cx + 6, y - 1, 1.3);
      f.line(cx - 8, y + 5, cx + 8, y + 5, 2);
    } else if (type === 'tomato') {
      f.circle(cx, y + 1, 10);
      f.poly([[cx - 6, y - 8], [cx, y - 11], [cx + 6, y - 8], [cx + 1, y - 6]], { stroke: true, lw: 2 });
      f.line(cx, y - 10, cx + 4, y - 16, 2.4);
      f.ellipse(cx - 3, y - 2, 3, 4.5, { stroke: true, lw: 1.6 });
    } else if (type === 'egg') {
      f.ellipse(cx - 2, y + 1, 13, 10, { stroke: true, lw: 2.4 });
      f.circle(cx + 3, y + 1, 5);
      f.circle(cx + 3, y, 1.4, { stroke: true, lw: 1.4 });
    } else {
      // coal: faceted lump with ember cracks
      f.poly([[cx - 2, y - 13], [cx + 10, y - 6], [cx + 11, y + 7], [cx - 1, y + 13], [cx - 12, y + 6], [cx - 11, y - 6]]);
      f.line(cx - 4, y - 3, cx + 4, y + 2, 2.4);
      f.line(cx + 1, y + 2, cx - 2, y + 8, 2.2);
      f.circle(cx + 5, y - 3, 1.6, { stroke: true, lw: 1.6 });
    }
  }
  function drawChef(f, cx, happy, phase) {
    var by = 230;
    // Pan with rim and long handle (food lands at y=238).
    f.ellipse(cx, by + 8, 48, 8);
    f.ellipse(cx, by + 5, 48, 8, { stroke: true, lw: 2.2 });
    f.line(cx + 42, by + 9, cx + 68, by + 1, 4.4);
    f.circle(cx + 69, by + 1, 3.2, { stroke: true, lw: 1.8 });
    // torso / double-breasted jacket
    f.rrect(cx - 16, by - 10, 32, 25, 6, { stroke: true, lw: 2.6 });
    f.line(cx, by - 8, cx, by + 12, 2.2);
    f.circle(cx - 6, by - 2, 1.8); f.circle(cx - 6, by + 5, 1.8);
    f.circle(cx + 6, by - 2, 1.8); f.circle(cx + 6, by + 5, 1.8);
    // arm to pan + apron knot
    f.line(cx + 14, by - 4, cx + 34, by + 6, 3);
    f.line(cx - 14, by - 4, cx - 24, by + 3, 3);
    // head, moustache, smiling eyes
    f.circle(cx - 2, by - 20, 11, { stroke: true, lw: 2.6 });
    f.poly([[cx - 10, by - 16], [cx - 2, by - 18], [cx + 6, by - 16], [cx - 2, by - 12]], { stroke: true, lw: 2 });
    if (happy) {
      f.line(cx - 8, by - 25, cx - 4, by - 22, 2); f.line(cx - 4, by - 25, cx - 8, by - 22, 2);
      f.line(cx + 2, by - 25, cx + 6, by - 22, 2); f.line(cx + 6, by - 25, cx + 2, by - 22, 2);
    } else {
      f.circle(cx - 6, by - 23, 1.9); f.circle(cx + 2, by - 23, 1.9);
    }
    // toque (puffy chef hat)
    f.rrect(cx - 14, by - 38, 25, 8, 3, { stroke: true, lw: 2.2 });
    f.circle(cx - 10, by - 42, 7, { stroke: true, lw: 2.2 });
    f.circle(cx + 1, by - 46, 9, { stroke: true, lw: 2.2 });
    f.circle(cx + 10, by - 41, 6.5, { stroke: true, lw: 2.2 });
    // steam curls above the pan
    if (phase !== undefined) {
      wave(f, cx - 26, cx - 10, by - 12 - Math.sin(phase) * 2, 2, phase, 1.8);
      wave(f, cx + 8, cx + 24, by - 16 - Math.cos(phase) * 2, 2, phase + 1, 1.8);
    }
  }
  E.registerCartridge({
    id: 'vesely-povar',
    title: 'Весёлый повар',
    label: 'ВЕСЁЛЫЙ ПОВАР',
    tag: 'Электроника · кухня',
    hint: 'Лови в сковороду булочки, помидоры и яйца, уворачивайся от угля. Три попадания угля — конец игры. ←/→ или D-pad/стик.',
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
        var type = r < 0.58 ? 'bun' : (r < 0.78 ? 'tomato' : (r < 0.89 ? 'egg' : 'coal'));
        v.items.push({ lane: lane, y: 62, type: type, wob: g.rand() * 6.28 });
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
      // Kitchen tiles, shelf with jars and pans.
      for (var tx = 64; tx <= 416; tx += 44) f.line(tx, 58, tx, 78, 1.1);
      f.line(48, 78, 432, 78, 1.3);
      for (var jx = 72; jx <= 400; jx += 82) {
        f.rrect(jx, 64, 12, 14, 3, { stroke: true, lw: 1.4 });
        f.line(jx + 3, 64, jx + 3, 61, 1.5); f.line(jx + 9, 64, jx + 9, 61, 1.5);
      }
      // Stove with burners and pot.
      f.line(40, 270, 440, 270, 2.2);
      f.ellipse(128, 254, 30, 7, { stroke: true, lw: 1.8 });
      f.ellipse(352, 254, 30, 7, { stroke: true, lw: 1.8 });
      f.rrect(114, 238, 28, 12, 3, { stroke: true, lw: 1.6 });
      f.ellipse(352, 248, 20, 5, { stroke: true, lw: 1.6 });
      // Ghost chef + pan.
      f.ellipse(240, 238, 46, 7, { stroke: true, lw: 1.5 });
      f.rrect(240 - 15, 222, 30, 26, 6, { stroke: true, lw: 1.5 });
      f.circle(238, 209, 11, { stroke: true, lw: 1.5 });
      f.circle(238, 190, 11, { stroke: true, lw: 1.5 });
      f.circle(230, 194, 7, { stroke: true, lw: 1.4 }); f.circle(246, 194, 7, { stroke: true, lw: 1.4 });
    },
    render: function (f, g) {
      var v = g.vars, ticks = g.ticks;
      hudLit(f, v.score, Math.max(0, Math.ceil(v.time)), 2);
      livesIcons(f, v.lives, false);
      // Gas flames under the burners.
      var fl = 1 + (Math.floor(ticks / 2) % 2) * 0.6;
      for (var s = 0; s < 3; s++) {
        f.poly([[112 + s * 9, 264], [116 + s * 9, 264 - 9 * fl], [120 + s * 9, 264]], { stroke: true, lw: 1.6, close: false });
        f.poly([[336 + s * 9, 264], [340 + s * 9, 264 - 8 * fl], [344 + s * 9, 264]], { stroke: true, lw: 1.6, close: false });
      }
      // Pot steam puffs.
      f.circle(128 + Math.sin(ticks * 0.1) * 3, 226 - (ticks % 12), 3, { stroke: true, lw: 1.6 });
      f.circle(130 - Math.sin(ticks * 0.1) * 2, 216 - (ticks % 12), 2.4, { stroke: true, lw: 1.5 });
      // Food falling.
      for (var i = 0; i < v.items.length; i++) {
        var it = v.items[i];
        drawFood(f, lanePx(it.lane) + Math.sin(ticks * 0.12 + it.wob) * 2, Math.min(it.y, 232), it.type, ticks * 0.15);
      }
      var cx = lanePx(v.px);
      drawChef(f, cx, v.flash > 0, ticks * 0.14);
      if (v.flash > 0) {
        spark(f, cx + 8, 224, 30, 8);
        f.text('+', cx + 30, 208, 18, { align: 'center', weight: 800 });
      }
      if (v.hitFlash > 0 && v.lastHitLane >= 0) {
        var hx = lanePx(v.lastHitLane);
        crossAt(f, hx, 252, 9);
        smokePuff(f, hx, 244, 7, ticks * 0.2);
      }
    }
  });

  /* ====================================================================== *
   *  4. ТАЙНЫ ОКЕАНА
   * ====================================================================== */
  function drawSeaItem(f, cx, y, type, ticks, idx) {
    if (type === 'pearl') {
      // open shell with a pearl
      f.ellipse(cx - 4, y + 6, 9, 5, { stroke: true, lw: 2.2 });
      f.ellipse(cx + 4, y + 6, 9, 5, { stroke: true, lw: 2.2 });
      f.circle(cx, y - 2, 8, { stroke: true, lw: 2.6 });
      f.circle(cx, y - 2, 3.2);
      f.circle(cx - 3, y - 5, 1.6, { stroke: true, lw: 1.4 });
      f.line(cx - 9, y + 10, cx - 12, y + 13, 1.8); f.line(cx + 9, y + 10, cx + 12, y + 13, 1.8);
    } else if (type === 'chest') {
      f.rrect(cx - 14, y - 8, 28, 20, 3);
      f.poly([[cx - 14, y - 8], [cx - 10, y - 15], [cx + 10, y - 15], [cx + 14, y - 8]]);
      f.line(cx - 14, y + 1, cx + 14, y + 1, 2.4);
      f.rrect(cx - 4, y - 2, 8, 8, 2, { stroke: true, lw: 2.2 });
      f.circle(cx, y + 2, 1.8);
      f.line(cx - 8, y - 11, cx - 8, y + 10, 1.6); f.line(cx + 8, y - 11, cx + 8, y + 10, 1.6);
      spark(f, cx + 12, y - 12, 8 + (Math.floor(ticks / 4 + idx) % 2) * 2, 4);
    } else {
      // jellyfish: pulsing dome + wavy tentacles
      var pulse = 1 + Math.sin(ticks * 0.25 + idx) * 0.12;
      f.ellipse(cx, y - 3, 12 * pulse, 9, { stroke: true, lw: 2.4 });
      f.ellipse(cx, y - 4, 6.5 * pulse, 4.5, { stroke: true, lw: 1.6 });
      f.circle(cx - 4, y - 3, 1.5); f.circle(cx + 4, y - 3, 1.5);
      for (var t = -2; t <= 2; t++) {
        var tx = cx + t * 5.2;
        var wob = Math.sin(ticks * 0.25 + idx + t) * 3;
        f.poly([[tx, y + 6], [tx - 2 + wob, y + 13], [tx + 2 - wob, y + 19], [tx - 1 + wob, y + 25]], { stroke: true, lw: 2, close: false });
      }
    }
  }
  function drawDiver(f, cx, ticks) {
    var kick = Math.sin(ticks * 0.25) * 4;
    // scuba tank
    f.rrect(cx - 24, 226, 9, 22, 4);
    f.line(cx - 20, 224, cx - 16, 230, 2.2);
    // body / wetsuit
    f.rrect(cx - 12, 226, 28, 22, 8, { stroke: true, lw: 2.6 });
    f.line(cx - 5, 230, cx - 5, 244, 1.8);
    f.line(cx + 3, 230, cx + 3, 244, 1.8);
    // arms + mask/head
    f.line(cx + 12, 232, cx + 28, 238, 3);
    f.circle(cx + 14, 221, 11, { stroke: true, lw: 2.6 });
    f.rrect(cx + 10, 216, 14, 8, 3, { stroke: true, lw: 2 });
    f.circle(cx + 18, 220, 2);
    f.line(cx + 22, 228, cx + 28, 226, 2.2);
    // fins
    f.poly([[cx - 8, 248], [cx + 2, 248], [cx - 12 + kick, 268], [cx - 24 + kick, 262]]);
    f.poly([[cx + 6, 248], [cx + 16, 248], [cx + 26 - kick, 266], [cx + 16 - kick, 270]]);
    // air bubbles trailing up-left
    for (var b = 0; b < 3; b++) {
      var by = 208 - ((ticks * 1.8 + b * 17) % 46);
      f.circle(cx + 6 - b * 6 + Math.sin(ticks * 0.18 + b) * 3, by, 2 + (b % 2) * 1.4, { stroke: true, lw: 1.6 });
    }
  }
  E.registerCartridge({
    id: 'tainy-okeana',
    title: 'Тайны океана',
    label: 'ТАЙНЫ ОКЕАНА',
    tag: 'Электроника · океан',
    hint: 'Собирай жемчуг и сундуки, уклоняйся от медуз. Три столкновения с медузами — погружение окончено. ←/→ или D-pad/стик.',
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
        var type = r < 0.64 ? 'pearl' : (r < 0.79 ? 'chest' : 'jelly');
        v.items.push({ lane: lane, y: 64, type: type, wob: g.rand() * 6.28 });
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
      // Waterline waves, light rays and seabed.
      wave(f, 40, 440, 56, 2, 0, 1.8);
      wave(f, 40, 440, 62, 1.5, 1.4, 1.2);
      f.line(150, 64, 120, 140, 1.2); f.line(240, 64, 232, 150, 1.2); f.line(330, 64, 360, 138, 1.2);
      var pts = [];
      for (var x = 40; x <= 440; x += 20) pts.push([x, 268 + Math.round(Math.sin(x * 0.09) * 4)]);
      f.poly(pts, { stroke: true, lw: 2.2, close: false });
      // Coral and seaweed.
      f.poly([[74, 266], [66, 246], [76, 230], [68, 214], [74, 204]], { stroke: true, lw: 1.8, close: false });
      f.poly([[90, 266], [98, 250], [92, 236], [100, 222]], { stroke: true, lw: 1.8, close: false });
      f.poly([[410, 266], [418, 248], [410, 234], [420, 216], [414, 206]], { stroke: true, lw: 1.8, close: false });
      f.circle(64, 266, 6, { stroke: true, lw: 1.4 }); f.circle(378, 267, 5, { stroke: true, lw: 1.4 });
      // starfish and shell on the sand
      f.poly([[138, 268], [142, 262], [148, 268], [141, 264], [145, 268]], { stroke: true, lw: 1.4 });
      f.ellipse(322, 267, 9, 4, { stroke: true, lw: 1.4 });
      // Ghost octopus on the right and diver in the centre.
      f.ellipse(440, 140, 20, 24, { stroke: true, lw: 1.8 });
      for (var t = 0; t < 4; t++) {
        var ty = 160 + t * 5, tx = 428 + t * 8;
        f.poly([[tx, ty], [tx - 8, ty + 14], [tx + 3, ty + 28], [tx - 5, ty + 42]], { stroke: true, lw: 1.6, close: false });
      }
      f.rrect(240 - 12, 226, 28, 22, 8, { stroke: true, lw: 1.6 });
      f.circle(254, 221, 10, { stroke: true, lw: 1.6 });
      f.ellipse(198, 112, 11, 14, { stroke: true, lw: 1.4 });
      f.rrect(304, 108, 24, 18, 3, { stroke: true, lw: 1.4 });
    },
    render: function (f, g) {
      var v = g.vars, ticks = g.ticks;
      hudLit(f, v.score, Math.max(0, Math.ceil(v.time)), 2);
      livesIcons(f, v.lives, false);
      // Rising bubbles.
      for (var b = 0; b < 8; b++) {
        var bx = 60 + ((b * 53 + Math.floor(ticks * 0.45)) % 320);
        var by = 258 - ((ticks * 1.4 + b * 37) % 180);
        f.circle(bx, by, 1.8 + (b % 3) * 0.8, { stroke: true, lw: 1.4 });
      }
      // Two little fish in the background.
      for (var s = 0; s < 2; s++) {
        var fx = 190 + s * 150 + Math.sin(ticks * 0.05 + s * 2) * 26;
        var fy = 92 + s * 8 + Math.sin(ticks * 0.11 + s) * 4;
        f.ellipse(fx, fy, 9, 4.5, { stroke: true, lw: 1.8 });
        f.poly([[fx + (s ? 9 : -9), fy], [fx + (s ? 15 : -15), fy - 5], [fx + (s ? 15 : -15), fy + 5]], { stroke: true, lw: 1.6 });
        f.circle(fx + (s ? -4 : 4), fy - 1, 1.2);
      }
      // Swaying seaweed near the seabed.
      for (var k = 0; k < 3; k++) {
        var sx = 58 + k * 14;
        var sw = Math.sin(ticks * 0.12 + k) * 4;
        f.poly([[sx, 266], [sx - 5 + sw, 248], [sx + 4 - sw, 232], [sx - 2 + sw, 216]], { stroke: true, lw: 2, close: false });
      }
      // Octopus with animated tentacle tips and eyes.
      f.ellipse(440, 140, 20, 24);
      f.ellipse(432, 134, 7, 8, { stroke: true, lw: 2.2 });
      f.ellipse(448, 134, 7, 8, { stroke: true, lw: 2.2 });
      f.circle(434, 136, 2.4); f.circle(450, 136, 2.4);
      for (var t = 0; t < 4; t++) {
        var ty = 160 + t * 5, tx = 428 + t * 8;
        var wob = Math.round(Math.sin(ticks * 0.12 + t) * 4);
        f.poly([[tx, ty], [tx - 8 + wob, ty + 14], [tx + 3 - wob, ty + 28], [tx - 5 + wob, ty + 42]], { stroke: true, lw: 2.8, close: false });
        f.circle(tx - 4 + wob * 0.6, ty + 18, 1.6, { stroke: true, lw: 1.4 });
      }
      // Collectibles and jellyfish.
      for (var i = 0; i < v.items.length; i++) {
        var it = v.items[i];
        drawSeaItem(f, lanePx(it.lane) + (it.type === 'jelly' ? Math.sin(ticks * 0.08 + it.wob) * 5 : 0), Math.min(it.y, 230), it.type, ticks, i);
      }
      var cx = lanePx(v.px);
      drawDiver(f, cx, ticks);
      if (v.flash > 0) {
        spark(f, cx + 8, 226, 28, 8);
        f.circle(cx + 8, 226, 12, { stroke: true, lw: 2 });
      }
      if (v.hitFlash > 0 && v.lastHitLane >= 0) {
        var hx = lanePx(v.lastHitLane);
        crossAt(f, hx, 252, 9);
        f.ellipse(hx, 246, 16, 9, { stroke: true, lw: 2 });
      }
    }
  });
})();
