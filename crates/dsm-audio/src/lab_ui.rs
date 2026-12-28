//! Embedded HTML/CSS/JS for the minimal playback lab (`audio_lab` binary).
//!
//! No external network resources: the page is a single self-contained string.
//! The UI talks only to the local loopback HTTP server started by `audio_lab`.

/// Complete single-page UI served at `GET /`.
pub const INDEX_HTML: &str = r##"<!doctype html>
<html lang="ru">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>dsm-audio · лаборатория воспроизведения</title>
<style>
:root {
  --bg: #0f1012;
  --panel: #17191c;
  --panel-2: #1e2125;
  --border: #2a2e34;
  --text: #e7e9ec;
  --muted: #8b929c;
  --accent: #8ab4f8;
  --accent-2: #e8c57a;
  --ok: #7dd3a8;
  --err: #ff8b8b;
  --mono: ui-monospace, SFMono-Regular, Consolas, "Liberation Mono", monospace;
}
* { box-sizing: border-box; }
html, body { margin: 0; padding: 0; background: var(--bg); color: var(--text);
  font: 14px/1.45 "Segoe UI", system-ui, -apple-system, Arial, sans-serif; }
main { max-width: 920px; margin: 0 auto; padding: 20px 16px 40px; }
header { margin-bottom: 16px; }
.brand { font-size: 20px; font-weight: 650; letter-spacing: .01em; }
.brand .dot { display: inline-block; width: 9px; height: 9px; border-radius: 50%;
  background: var(--ok); margin-right: 8px; vertical-align: 1px; }
.brand small { color: var(--muted); font-weight: 400; font-size: 12px; margin-left: 6px; font-family: var(--mono); }
.sub { color: var(--muted); font-size: 12.5px; margin-top: 2px; }
.panel { background: var(--panel); border: 1px solid var(--border); border-radius: 8px;
  padding: 12px 14px; margin-bottom: 10px; }
.row { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; }
.spacer { flex: 1 1 auto; }
.muted { color: var(--muted); }
.small { font-size: 12px; }
.mono { font-family: var(--mono); }
.btn { display: inline-flex; align-items: center; justify-content: center; gap: 6px;
  min-height: 32px; padding: 5px 12px; border-radius: 6px; border: 1px solid var(--border);
  background: var(--panel-2); color: var(--text); cursor: pointer; font: inherit; text-decoration: none;
  user-select: none; }
.btn:hover:not(:disabled) { border-color: #444a53; background: #24282d; }
.btn:disabled { opacity: .45; cursor: default; }
.btn.primary { background: #263a5c; border-color: #3c5f96; }
.btn.primary:hover:not(:disabled) { background: #2e4770; border-color: #5580c4; }
.btn.ghost { background: transparent; }
.btn.small { min-height: 26px; padding: 2px 9px; font-size: 12px; }
.btn.active { background: #263a5c; border-color: var(--accent); color: #fff; }
.link { background: none; border: 0; padding: 0; color: var(--muted); text-decoration: underline;
  cursor: pointer; font: inherit; }
.link:hover { color: var(--text); }
.drop { margin-top: 8px; border: 1px dashed #383d45; border-radius: 6px; padding: 8px 10px;
  color: var(--muted); font-size: 12px; text-align: center; }
.drop.hot { border-color: var(--accent); color: var(--text); background: #1a2433; }
.modes { display: flex; flex-wrap: wrap; gap: 6px; }
.modes .btn { font-family: var(--mono); font-size: 12.5px; }
#modeHint { margin-top: 6px; font-size: 12px; }
.transport .progress { display: flex; align-items: center; gap: 10px; margin: 12px 0 6px; }
.bar { flex: 1 1 auto; height: 8px; border-radius: 4px; background: #24282e; overflow: hidden; cursor: pointer; }
.fill { height: 100%; width: 0%; background: var(--accent); }
#time { min-width: 132px; text-align: right; font-size: 12px; color: var(--muted); }
.status { min-height: 20px; margin-top: 4px; }
#renderInfo { margin-top: 3px; white-space: pre-wrap; }
.error { margin-top: 8px; padding: 7px 9px; border: 1px solid #6a3030; border-radius: 6px;
  background: #2a1616; color: var(--err); font-size: 12.5px; white-space: pre-wrap; }
.section-title { font-weight: 600; }
.vol { display: inline-flex; align-items: center; gap: 6px; color: var(--muted); font-size: 12px; }
.vol input { width: 110px; accent-color: var(--accent); }
.playlist { list-style: none; margin: 8px 0 0; padding: 0; display: flex; flex-direction: column; gap: 4px; }
.track { display: flex; align-items: center; gap: 8px; padding: 7px 9px; border: 1px solid transparent;
  border-radius: 6px; background: #14161a; cursor: pointer; }
.track:hover { background: #191c21; }
.track.selected { border-color: #3f5069; background: #1a2029; }
.track.current { border-left: 3px solid var(--accent); padding-left: 7px; }
.track-main { flex: 1 1 auto; min-width: 0; display: flex; flex-wrap: wrap; align-items: baseline; gap: 4px 8px; }
.badge { flex: 0 0 auto; font-family: var(--mono); font-size: 10.5px; letter-spacing: .04em;
  padding: 1px 5px; border-radius: 4px; border: 1px solid var(--border); color: var(--muted); }
.badge.builtin { color: var(--accent-2); border-color: #5b4a28; }
.badge.wav { color: var(--ok); border-color: #2f5c49; }
.badge.midi { color: var(--accent); border-color: #344d78; }
.track-name { font-weight: 550; word-break: break-word; }
.track-detail { color: var(--muted); font-size: 11.5px; }
.track-actions { flex: 0 0 auto; display: flex; gap: 4px; align-items: center; }
.note { margin: 10px 0 0; line-height: 1.5; }
footer { margin-top: 14px; display: flex; flex-wrap: wrap; gap: 6px; align-items: center; }
@media (max-width: 560px) {
  .track { align-items: flex-start; flex-direction: column; }
  .track-actions { width: 100%; justify-content: flex-end; }
  .vol input { width: 86px; }
}
</style>
</head>
<body>
<main>
  <header>
    <div class="brand"><span class="dot"></span>dsm-audio <small id="version"></small></div>
    <div class="sub">лаборатория воспроизведения · декодирование → перекодирование на лету · локальный WASAPI-вывод</div>
  </header>

  <section class="panel">
    <div class="row">
      <label class="btn primary" for="fileInput">＋ Добавить файлы…</label>
      <input id="fileInput" type="file" accept=".wav,.flac,.mid,.midi,audio/wav,audio/flac,audio/midi" multiple hidden>
      <span id="uploadStatus" class="muted small"></span>
      <span class="spacer"></span>
      <span class="muted small">проводник · WAV / FLAC / MIDI</span>
    </div>
    <div id="dropZone" class="drop">Перетащите сюда .wav, .flac или .mid/.midi — или выберите файлы через проводник</div>
  </section>

  <section class="panel">
    <div class="modes" id="modes" role="group" aria-label="Режим перекодирования"></div>
    <div id="modeHint" class="muted"></div>
  </section>

  <section class="panel transport">
    <div class="row">
      <button id="playBtn" class="btn primary" title="Запустить выбранный файл в выбранном режиме">▶ Играть</button>
      <button id="pauseBtn" class="btn" disabled>⏸ Пауза</button>
      <button id="stopBtn" class="btn" disabled>⏹ Стоп</button>
      <span class="spacer"></span>
      <label class="vol" title="Громкость вывода">Громкость <input id="volume" type="range" min="0" max="1.5" step="0.01" value="0.85"></label>
      <button id="exportBtn" class="btn ghost small" title="Сохранить выбранный файл, перекодированный в текущий режим">Скачать WAV</button>
      <button id="exportFlacBtn" class="btn ghost small" title="Сохранить выбранный файл в FLAC (8/16/24 бит по режиму)">Скачать FLAC</button>
    </div>
    <div class="progress">
      <div class="bar" id="progressBar" title="Клик — перемотка"><div class="fill" id="progressFill"></div></div>
      <span id="time" class="mono">0:00.0 / 0:00.0</span>
    </div>
    <div id="status" class="status muted">Готово. Выберите файл и нажмите «Играть».</div>
    <div id="renderInfo" class="mono small muted"></div>
    <div id="error" class="error" hidden></div>
  </section>

  <section class="panel">
    <div class="row">
      <div class="section-title">Список воспроизведения</div>
      <span class="spacer"></span>
      <span id="trackCount" class="muted small"></span>
    </div>
    <ul id="playlist" class="playlist"></ul>
    <p class="note muted small"><b>8-bit (Dendy/NES):</b> MIDI и встроенный PS1 boot пересобираются в 8-битный chiptune (2 pulse-канала, triangle-бас, LFSR-шум) и квантуются в U8 без дизера; WAV/FLAC идут через 8-битный DAC-тракт (mono, 11.025 кГц sample-hold, U8 без дизера). <b>16-bit (ретро-PCM):</b> винтажный 16-битный PCM 32 кГц-класса — HPF 95 Гц (плотнее низ), LP 15 кГц (4-й порядок), 32 кГц sample-hold, LP 15.5 кГц, I16 + TPDF; верхние ноты и воздух до ~14 кГц сохранены, но низ легче и есть 16-битный характер (не Sega FM). <b>32-bit (float):</b> полная полоса 48 кГц, прозрачный тракт. <b>MIDI-синтезатор:</b> 64 тембра, барабаны, реверб. PS1 boot (15 с, с кодой и пост-эффектами) — оригинальная синтезированная аппроксимация для внутренней настройки (не запись и не сэмпл Sony). Экспорт — WAV или FLAC (FLAC: 8/16/24 бит по режиму).</p>
  </section>

  <footer class="muted small">
    <span>локальный сервер 127.0.0.1</span><span>·</span>
    <button id="quitBtn" class="link" title="Остановить локальный сервер audio_lab">закрыть сервер</button>
    <span>·</span><span id="footerNote"></span>
  </footer>
</main>

<script>
"use strict";
(function () {
  const state = {
    tracks: [],
    modes: [],
    playback: null,
    selectedId: null,
    mode: "midi",
    clientError: "",
    busy: false,
    tracksSig: "",
    volumeSynced: false,
    uploadNote: "",
    quit: false,
    pollTimer: null,
  };

  const $ = (id) => document.getElementById(id);
  const els = {
    version: $("version"),
    footerNote: $("footerNote"),
    fileInput: $("fileInput"),
    uploadStatus: $("uploadStatus"),
    dropZone: $("dropZone"),
    modes: $("modes"),
    modeHint: $("modeHint"),
    playBtn: $("playBtn"),
    pauseBtn: $("pauseBtn"),
    stopBtn: $("stopBtn"),
    volume: $("volume"),
    exportBtn: $("exportBtn"),
    exportFlacBtn: $("exportFlacBtn"),
    progressBar: $("progressBar"),
    progressFill: $("progressFill"),
    time: $("time"),
    status: $("status"),
    renderInfo: $("renderInfo"),
    error: $("error"),
    trackCount: $("trackCount"),
    playlist: $("playlist"),
    quitBtn: $("quitBtn"),
  };

  function fmtTime(seconds) {
    if (!isFinite(seconds) || seconds < 0) seconds = 0;
    const m = Math.floor(seconds / 60);
    const s = seconds - m * 60;
    return m + ":" + (s < 10 ? "0" : "") + s.toFixed(1);
  }

  function escapeText(value) {
    return value == null ? "" : String(value);
  }

  function trackById(id) {
    return state.tracks.find((t) => t.id === id) || null;
  }

  function currentModeMeta() {
    return state.modes.find((m) => m.id === state.mode) || null;
  }

  function showError(text) {
    if (text) {
      els.error.hidden = false;
      els.error.textContent = text;
    } else {
      els.error.hidden = true;
      els.error.textContent = "";
    }
  }

  async function api(path, options) {
    const response = await fetch(path, options || {});
    let data = null;
    const text = await response.text();
    try { data = text ? JSON.parse(text) : null; } catch (_) { data = null; }
    if (!response.ok || !data || data.ok === false) {
      const msg = data && data.error ? data.error : ("HTTP " + response.status);
      throw new Error(msg);
    }
    return data;
  }

  function buildModeButtons() {
    if (els.modes.childElementCount) return;
    for (const mode of state.modes) {
      const button = document.createElement("button");
      button.type = "button";
      button.className = "btn";
      button.dataset.mode = mode.id;
      button.textContent = mode.label;
      button.title = mode.pipeline;
      button.addEventListener("click", () => onModeClick(mode.id));
      els.modes.appendChild(button);
    }
  }

  function updateModeButtons() {
    for (const button of els.modes.querySelectorAll("button[data-mode]")) {
      button.classList.toggle("active", button.dataset.mode === state.mode);
    }
    const meta = currentModeMeta();
    els.modeHint.textContent = meta ? ("Режим: " + meta.label + " · " + meta.pipeline) : "";
  }

  function onModeClick(modeId) {
    if (state.busy) return;
    state.mode = modeId;
    updateModeButtons();
    const pb = state.playback;
    // Changing the mode during playback/pause recompiles the current track
    // and restarts it in the new mode immediately.
    if (pb && pb.current_id != null && (pb.state === "playing" || pb.state === "paused")) {
      playTrack(pb.current_id, modeId);
    } else {
      refresh();
    }
  }

  function trackSignature(tracks) {
    return tracks.map((t) => [t.id, t.name, t.kind, t.size, t.detail, t.duration].join("|")).join(";");
  }

  function renderPlaylist(force) {
    const sig = trackSignature(state.tracks);
    if (!force && sig === state.tracksSig) {
      updatePlaylistClasses();
      return;
    }
    state.tracksSig = sig;
    els.playlist.replaceChildren();
    for (const track of state.tracks) {
      const li = document.createElement("li");
      li.className = "track";
      li.dataset.id = String(track.id);

      const main = document.createElement("div");
      main.className = "track-main";
      const badge = document.createElement("span");
      badge.className = "badge " + track.kind;
      badge.textContent = track.kind_label;
      const name = document.createElement("span");
      name.className = "track-name";
      name.textContent = track.name;
      const detail = document.createElement("span");
      detail.className = "track-detail";
      detail.textContent = track.detail + (track.size ? " · " + Math.max(1, Math.round(track.size / 1024)) + " КБ" : "");
      main.append(badge, name, detail);

      const actions = document.createElement("div");
      actions.className = "track-actions";
      const play = document.createElement("button");
      play.type = "button";
      play.className = "btn small";
      play.textContent = "▶";
      play.title = "Играть в выбранном режиме";
      play.addEventListener("click", (event) => {
        event.stopPropagation();
        state.selectedId = track.id;
        playTrack(track.id, state.mode);
      });
      const exportBtn = document.createElement("button");
      exportBtn.type = "button";
      exportBtn.className = "btn small ghost";
      exportBtn.textContent = "WAV";
      exportBtn.title = "Скачать WAV в текущем режиме";
      exportBtn.addEventListener("click", (event) => {
        event.stopPropagation();
        downloadTrack(track.id, state.mode, "wav");
      });
      const flacBtn = document.createElement("button");
      flacBtn.type = "button";
      flacBtn.className = "btn small ghost";
      flacBtn.textContent = "FLAC";
      flacBtn.title = "Скачать FLAC в текущем режиме (8/16/24 бит)";
      flacBtn.addEventListener("click", (event) => {
        event.stopPropagation();
        downloadTrack(track.id, state.mode, "flac");
      });
      actions.append(play, exportBtn, flacBtn);
      if (!track.builtin) {
        const remove = document.createElement("button");
        remove.type = "button";
        remove.className = "btn small ghost";
        remove.textContent = "×";
        remove.title = "Удалить из списка";
        remove.addEventListener("click", (event) => {
          event.stopPropagation();
          removeTrack(track.id);
        });
        actions.append(remove);
      }

      li.append(main, actions);
      li.addEventListener("click", () => {
        state.selectedId = track.id;
        updatePlaylistClasses();
        updateExportButton();
      });
      li.addEventListener("dblclick", () => {
        state.selectedId = track.id;
        playTrack(track.id, state.mode);
      });
      els.playlist.appendChild(li);
    }
    updatePlaylistClasses();
  }

  function updatePlaylistClasses() {
    const pb = state.playback;
    const currentId = pb && pb.current_id != null ? pb.current_id : null;
    for (const li of els.playlist.children) {
      const id = Number(li.dataset.id);
      li.classList.toggle("selected", id === state.selectedId);
      li.classList.toggle("current", id === currentId && (pb.state === "playing" || pb.state === "paused"));
    }
    els.trackCount.textContent = state.tracks.length + " " + (state.tracks.length === 1 ? "файл" : "файлов");
  }

  function updateExportButton() {
    els.exportBtn.disabled = state.selectedId == null || state.busy;
    els.exportFlacBtn.disabled = state.selectedId == null || state.busy;
  }

  function applyState(data) {
    state.tracks = data.tracks || [];
    state.modes = data.modes || [];
    state.playback = data.playback || null;
    buildModeButtons();
    if (state.selectedId == null || !trackById(state.selectedId)) {
      state.selectedId = state.tracks.length ? state.tracks[0].id : null;
    }
    updateModeButtons();
    renderPlaylist(false);
    updateTransport();
  }

  function updateTransport() {
    const pb = state.playback;
    const stateName = pb ? pb.state : "idle";
    const render = pb && pb.render ? pb.render : null;
    const track = render ? trackById(render.track_id) : null;
    const duration = pb && pb.duration ? pb.duration : (render ? render.duration : 0);
    const position = pb ? Math.min(pb.position || 0, duration || (pb.position || 0)) : 0;

    if (pb && pb.volume != null && !state.volumeSynced) {
      els.volume.value = String(pb.volume);
      state.volumeSynced = true;
    }

    // Progress and time.
    const shownDuration = duration > 0 ? duration : (render ? render.duration : 0);
    const ratio = shownDuration > 0 ? Math.max(0, Math.min(1, position / shownDuration)) : 0;
    els.progressFill.style.width = (ratio * 100).toFixed(2) + "%";
    els.time.textContent = fmtTime(position) + " / " + fmtTime(shownDuration);

    // Transport buttons.
    const hasCurrent = pb && pb.current_id != null;
    const active = stateName === "playing" || stateName === "paused";
    els.playBtn.disabled = state.busy || state.selectedId == null || stateName === "playing";
    els.pauseBtn.disabled = state.busy || !active;
    els.pauseBtn.textContent = stateName === "paused" ? "▶ Продолжить" : "⏸ Пауза";
    els.stopBtn.disabled = state.busy || (!hasCurrent && !active && stateName !== "finished");
    updateExportButton();

    // Status line.
    let statusText = "Готово. Выберите файл и нажмите «Играть».";
    if (stateName === "playing") {
      statusText = "Играет: " + (track ? track.name : "файл") + " · " + (render ? render.mode_label : "");
    } else if (stateName === "paused") {
      statusText = "Пауза: " + (track ? track.name : "файл") + " · " + (render ? render.mode_label : "");
    } else if (stateName === "finished") {
      statusText = "Завершено: " + (track ? track.name : "файл") + " · " + (render ? render.mode_label : "");
    } else if (hasCurrent) {
      statusText = "Остановлено: " + (track ? track.name : "файл") + " · " + (render ? render.mode_label : "");
    } else if (state.busy) {
      statusText = "Перекодирование и запуск…";
    }
    els.status.textContent = statusText;

    // Engineering details of the last render.
    if (render) {
      const lufs = render.lufs == null ? "—" : render.lufs.toFixed(2) + " LUFS";
      const src = ((render.source_sample_rate || 0) / 1000).toFixed(1) + " кГц " +
        (render.source_channels === 1 ? "mono" : render.source_channels + " ch") + " → 48 кГц stereo";
      const quantText = render.quantized
        ? (render.dither === "none" ? " (без дизера)" : " + " + render.dither)
        : " (без квантования)";
      els.renderInfo.textContent =
        "формат " + render.format + quantText +
        " · " + src + " · рендер " + render.render_ms.toFixed(1) + " мс" +
        " · peak " + Number(render.peak).toFixed(3) + " · " + lufs + "\n" + render.notes;
    } else {
      els.renderInfo.textContent = "";
    }

    // Error box: server-side playback/compile errors have priority.
    const serverError = (pb && (pb.error || pb.player_error)) || "";
    showError(state.clientError || serverError);

    updatePlaylistClasses();
  }

  async function refresh() {
    if (state.quit) return;
    try {
      const data = await api("/api/state");
      applyState(data);
      if (data.version) {
        els.version.textContent = "v" + data.version;
        els.footerNote.textContent = "v" + data.version;
      }
    } catch (error) {
      state.clientError = "Сервер недоступен: " + error.message;
      showError(state.clientError);
    }
  }

  function setBusy(busy) {
    state.busy = busy;
    updateTransport();
  }

  async function playTrack(id, mode) {
    if (state.busy || id == null) return;
    state.selectedId = id;
    state.mode = mode;
    updateModeButtons();
    state.clientError = "";
    setBusy(true);
    els.status.textContent = "Перекодирование и запуск…";
    showError("");
    try {
      const data = await api("/api/play?id=" + encodeURIComponent(id) + "&mode=" + encodeURIComponent(mode), { method: "POST" });
      if (data.state) applyState(data.state);
    } catch (error) {
      state.clientError = error.message;
      showError(error.message);
    } finally {
      setBusy(false);
      refresh();
    }
  }

  async function postAction(path) {
    if (state.busy) return;
    state.clientError = "";
    try {
      await api(path, { method: "POST" });
    } catch (error) {
      state.clientError = error.message;
      showError(error.message);
    }
    refresh();
  }

  function onPauseClick() {
    const pb = state.playback;
    if (!pb) return;
    if (pb.state === "playing") postAction("/api/pause");
    else if (pb.state === "paused") postAction("/api/resume");
  }

  function onPlayClick() {
    if (state.selectedId != null) playTrack(state.selectedId, state.mode);
  }

  async function removeTrack(id) {
    if (state.busy) return;
    try {
      await api("/api/remove?id=" + encodeURIComponent(id), { method: "POST" });
    } catch (error) {
      state.clientError = error.message;
    }
    refresh();
  }

  async function downloadTrack(id, mode, format) {
    state.clientError = "";
    const fmt = format === "flac" ? "flac" : "wav";
    try {
      const response = await fetch("/api/export?id=" + encodeURIComponent(id) + "&mode=" + encodeURIComponent(mode) + "&format=" + fmt);
      if (!response.ok) {
        let message = "HTTP " + response.status;
        try { const data = await response.json(); if (data && data.error) message = data.error; } catch (_) {}
        throw new Error(message);
      }
      const blob = await response.blob();
      let filename = "track-" + mode + "." + fmt;
      const disposition = response.headers.get("Content-Disposition") || "";
      const match = /filename="([^"]+)"/.exec(disposition);
      if (match) filename = match[1];
      const url = URL.createObjectURL(blob);
      const link = document.createElement("a");
      link.href = url;
      link.download = filename;
      document.body.appendChild(link);
      link.click();
      link.remove();
      setTimeout(() => URL.revokeObjectURL(url), 5000);
      els.uploadStatus.textContent = "Сохранено: " + filename;
      setTimeout(() => { if (els.uploadStatus.textContent.startsWith("Сохранено:")) els.uploadStatus.textContent = ""; }, 4000);
    } catch (error) {
      state.clientError = "Экспорт: " + error.message;
      showError(state.clientError);
    }
  }

  async function uploadFiles(fileList) {
    const files = Array.from(fileList || []);
    if (!files.length) return;
    let lastId = null;
    const errors = [];
    for (let i = 0; i < files.length; i++) {
      const file = files[i];
      els.uploadStatus.textContent = "Загрузка " + (i + 1) + "/" + files.length + ": " + file.name + "…";
      try {
        const response = await fetch("/api/upload?name=" + encodeURIComponent(file.name), {
          method: "POST",
          headers: { "Content-Type": "application/octet-stream" },
          body: file,
        });
        const data = await response.json().catch(() => null);
        if (!response.ok || !data || data.ok === false) {
          throw new Error(data && data.error ? data.error : ("HTTP " + response.status));
        }
        lastId = data.id;
        if (data.state) applyState(data.state);
      } catch (error) {
        errors.push(file.name + ": " + error.message);
      }
    }
    if (lastId != null) {
      state.selectedId = lastId;
      renderPlaylist(true);
      updateTransport();
    }
    if (errors.length) {
      state.clientError = "Загрузка: " + errors.join("; ");
      els.uploadStatus.textContent = "Ошибка загрузки";
      showError(state.clientError);
    } else {
      state.clientError = "";
      els.uploadStatus.textContent = "Добавлено файлов: " + files.length;
      showError("");
    }
    setTimeout(() => { if (!state.clientError) els.uploadStatus.textContent = ""; }, 4000);
    refresh();
  }

  // --- event wiring -------------------------------------------------------
  els.fileInput.addEventListener("change", () => {
    uploadFiles(els.fileInput.files);
    els.fileInput.value = "";
  });

  for (const eventName of ["dragenter", "dragover"]) {
    els.dropZone.addEventListener(eventName, (event) => {
      event.preventDefault();
      els.dropZone.classList.add("hot");
    });
  }
  for (const eventName of ["dragleave", "dragend"]) {
    els.dropZone.addEventListener(eventName, () => els.dropZone.classList.remove("hot"));
  }
  els.dropZone.addEventListener("drop", (event) => {
    event.preventDefault();
    els.dropZone.classList.remove("hot");
    if (event.dataTransfer && event.dataTransfer.files) uploadFiles(event.dataTransfer.files);
  });
  window.addEventListener("dragover", (event) => event.preventDefault());
  window.addEventListener("drop", (event) => event.preventDefault());

  els.playBtn.addEventListener("click", onPlayClick);
  els.pauseBtn.addEventListener("click", onPauseClick);
  els.stopBtn.addEventListener("click", () => postAction("/api/stop"));
  els.exportBtn.addEventListener("click", () => {
    if (state.selectedId != null) downloadTrack(state.selectedId, state.mode, "wav");
  });
  els.exportFlacBtn.addEventListener("click", () => {
    if (state.selectedId != null) downloadTrack(state.selectedId, state.mode, "flac");
  });

  els.volume.addEventListener("change", async () => {
    const value = Number(els.volume.value);
    if (!isFinite(value)) return;
    try {
      await api("/api/volume?value=" + encodeURIComponent(value.toFixed(3)), { method: "POST" });
    } catch (error) {
      state.clientError = error.message;
      showError(error.message);
    }
    refresh();
  });

  els.progressBar.addEventListener("click", (event) => {
    const pb = state.playback;
    if (!pb || (pb.state !== "playing" && pb.state !== "paused")) return;
    const duration = pb.duration || 0;
    if (!(duration > 0)) return;
    const rect = els.progressBar.getBoundingClientRect();
    const ratio = Math.max(0, Math.min(1, (event.clientX - rect.left) / rect.width));
    postAction("/api/seek?seconds=" + encodeURIComponent((ratio * duration).toFixed(3)));
  });

  els.quitBtn.addEventListener("click", async () => {
    if (!confirm("Остановить локальный сервер audio_lab?")) return;
    try { await api("/api/quit", { method: "POST" }); } catch (_) {}
    state.quit = true;
    if (state.pollTimer) clearInterval(state.pollTimer);
    els.status.textContent = "Сервер остановлен. Окно можно закрыть.";
    showError("");
    document.querySelectorAll("button, input").forEach((el) => { el.disabled = true; });
  });

  document.addEventListener("keydown", (event) => {
    if (event.target && ["INPUT", "TEXTAREA", "SELECT"].includes(event.target.tagName)) return;
    if (event.code === "Space") {
      event.preventDefault();
      const pb = state.playback;
      if (pb && pb.state === "playing") onPauseClick();
      else if (pb && pb.state === "paused") onPauseClick();
      else onPlayClick();
    }
  });

  refresh();
  state.pollTimer = setInterval(refresh, 300);
})();
</script>
</body>
</html>
"##;
