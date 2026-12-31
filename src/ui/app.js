/* ==========================================================================
   DualSense Mouse v2 — web UI controller
   Vanilla JS, no external dependencies. Talks only to same-origin /api/*.
   ========================================================================== */
(function () {
  'use strict';

  /* ---------------------------------------------------------------------- *
   *  Constants & fallbacks
   * ---------------------------------------------------------------------- */
  const TOKEN_KEY = 'dsm_token';
  const MAX_PROFILES = 50;
  const LIVE_STREAM_RETRY_MS = 700;
  const SAVE_DEBOUNCE_MS = 350;
  const FOCUS_HEARTBEAT_MS = 1500;
  const LOGS_POLL_MS = 2000;
  // Onboarding + HUD timing (ms)
  const ONBOARDING_PROBE_MS = 900;
  const ONBOARDING_HINT_MS = 3600;
  const HUD_BOOT_MS = 1500;
  // Step 1 reveal choreography: the reveal starts only after the program has
  // confirmed which controller connected (controller_kind), then shows the
  // iridescent rim/silhouette (rainbow), the zoom-in from shadow into keynote
  // light with the real photo (light) and only then flips to Step 2.
  const OB_KIND_CONFIRM_MS = 650;      // fallback wait if the first live frame carries no specific kind
  const OB_REVEAL_LIGHT_AT_MS = 1000;  // rainbow / identification window before the model emerges
  const OB_REVEAL_RAINBOW_MS = 2600;   // full reveal window before the flip (1.6 s zoom-in from shadow)
  const OB_FLIP_20F_MS = Math.round(20 * 1000 / 60); // 20 frames at 60 fps = 333 ms (<0.5 s)
  const HUD_SHUTDOWN_MS = 700;
  const HUD_IDLE_MS = 3500;
  const FLIP_OUT_MS = 240;
  const FLIP_IN_MS = 300;
  // Return-to-step-1 transition: a literal reverse flip-over (mirrored axis
  // relative to the forward flip), split into the outgoing and incoming halves.
  const FLIP_BACK_OUT_MS = 200;
  const FLIP_BACK_IN_MS = 260;
  const PAD_SHAPES = ['neutral', 'dualsense', 'xbox'];

  // Connection/onboarding state machine (UI side). Persisted stage lives in
  // config.app.onboarding: not_started | step1 | step2 | done | dismissed.
  // Step 1 is shown automatically whenever no valid gamepad data arrives;
  // step 2 is the live-input check; "done" lets a reconnect return to the UI.
  const ob = {
    active: false,
    probeDone: false,
    probeTimer: null,
    step: 0,
    via: '',
    online: false,
    checking: false,
    hintWarn: false,
    hintTimer: null,
    checkTimer: null,
    enteredAt: 0,
    baseline: null,
    responded: false,
    responseSummary: '',
    bypassed: false,
    flipping: false,
    linkTimer: null,
    flipTimer: null,
    flipTimer2: null,
    reverseTimer: null,
    revealing: false,
    rainbowTimer: null,
    revealTimer: null,
    revealToken: 0,
  };

  const FALLBACK_SOURCES = [
    { id: 'cross', label: '× Крест', group: 'Кнопки', kind: 'button' },
    { id: 'circle', label: '○ Круг', group: 'Кнопки', kind: 'button' },
    { id: 'triangle', label: '△ Треугольник', group: 'Кнопки', kind: 'button' },
    { id: 'square', label: '□ Квадрат', group: 'Кнопки', kind: 'button' },
    { id: 'l1', label: 'L1', group: 'Курки', kind: 'button' },
    { id: 'r1', label: 'R1', group: 'Курки', kind: 'button' },
    { id: 'l2', label: 'L2', group: 'Триггеры', kind: 'trigger' },
    { id: 'r2', label: 'R2', group: 'Триггеры', kind: 'trigger' },
    { id: 'l3', label: 'L3', group: 'Стики', kind: 'button' },
    { id: 'r3', label: 'R3', group: 'Стики', kind: 'button' },
    { id: 'create', label: 'Create', group: 'Служебные', kind: 'button' },
    { id: 'options', label: 'Options', group: 'Служебные', kind: 'button' },
    { id: 'ps', label: 'PS', group: 'Служебные', kind: 'button' },
    { id: 'mute', label: 'Mute', group: 'Служебные', kind: 'button' },
    { id: 'touch_click', label: 'Клик тачпадом', group: 'Тачпад', kind: 'button' },
    { id: 'dpad_up', label: 'D-pad ↑', group: 'D-pad', kind: 'button' },
    { id: 'dpad_down', label: 'D-pad ↓', group: 'D-pad', kind: 'button' },
    { id: 'dpad_left', label: 'D-pad ←', group: 'D-pad', kind: 'button' },
    { id: 'dpad_right', label: 'D-pad →', group: 'D-pad', kind: 'button' },
    { id: 'square+cross', label: '□ + ×', group: 'Слой □', kind: 'chord' },
    { id: 'square+circle', label: '□ + ○', group: 'Слой □', kind: 'chord' },
    { id: 'square+triangle', label: '□ + △', group: 'Слой □', kind: 'chord' },
    { id: 'square+l1', label: '□ + L1', group: 'Слой □', kind: 'chord' },
    { id: 'square+r1', label: '□ + R1', group: 'Слой □', kind: 'chord' },
    { id: 'square+l2', label: '□ + L2', group: 'Слой □', kind: 'chord' },
    { id: 'square+r2', label: '□ + R2', group: 'Слой □', kind: 'chord' },
    { id: 'square+l3', label: '□ + L3', group: 'Слой □', kind: 'chord' },
    { id: 'square+r3', label: '□ + R3', group: 'Слой □', kind: 'chord' },
    { id: 'square+dpad_up', label: '□ + D-pad ↑', group: 'Слой □', kind: 'chord' },
    { id: 'square+dpad_down', label: '□ + D-pad ↓', group: 'Слой □', kind: 'chord' },
    { id: 'square+dpad_left', label: '□ + D-pad ←', group: 'Слой □', kind: 'chord' },
    { id: 'square+dpad_right', label: '□ + D-pad →', group: 'Слой □', kind: 'chord' },
    { id: 'square+create', label: '□ + Create', group: 'Слой □', kind: 'chord' },
    { id: 'square+options', label: '□ + Options', group: 'Слой □', kind: 'chord' },
    { id: 'square+ps', label: '□ + PS', group: 'Слой □', kind: 'chord' },
    { id: 'square+mute', label: '□ + Mute', group: 'Слой □', kind: 'chord' },
    { id: 'square+touch_click', label: '□ + клик тачпада', group: 'Слой □', kind: 'chord' },
  ];

  // Keyboard macro limits mirror src/model.rs.
  const MAX_MACRO_STEPS = 64;
  const MACRO_HOLD_MAX = 2000;
  const MACRO_PAUSE_MAX = 5000;
  const MACRO_TOTAL_MAX = 30000;
  const SQUARE_PARTNERS = ['cross', 'circle', 'triangle', 'l1', 'r1', 'l2', 'r2', 'l3', 'r3',
    'dpad_up', 'dpad_down', 'dpad_left', 'dpad_right', 'create', 'options', 'ps', 'mute', 'touch_click'];

  // DOOM control editor mirrors DOOM_CONTROLS / DOOM_ACTIONS / DOOM_LAYOUTS in src/model.rs.
  const DOOM_CONTROLS = [
    ['ls_up', 'Левый стик ↑', 'Левый стик'], ['ls_down', 'Левый стик ↓', 'Левый стик'],
    ['ls_left', 'Левый стик ←', 'Левый стик'], ['ls_right', 'Левый стик →', 'Левый стик'],
    ['rs_up', 'Правый стик ↑', 'Правый стик'], ['rs_down', 'Правый стик ↓', 'Правый стик'],
    ['rs_left', 'Правый стик ←', 'Правый стик'], ['rs_right', 'Правый стик →', 'Правый стик'],
    ['dpad_up', 'D-pad ↑', 'D-pad'], ['dpad_down', 'D-pad ↓', 'D-pad'],
    ['dpad_left', 'D-pad ←', 'D-pad'], ['dpad_right', 'D-pad →', 'D-pad'],
    ['cross', '× Крест', 'Лицевые кнопки'], ['circle', '○ Круг', 'Лицевые кнопки'],
    ['triangle', '△ Треугольник', 'Лицевые кнопки'], ['square', '□ Квадрат', 'Лицевые кнопки'],
    ['l1', 'L1', 'Плечи и курки'], ['r1', 'R1', 'Плечи и курки'],
    ['l2', 'L2', 'Плечи и курки'], ['r2', 'R2', 'Плечи и курки'],
    ['l3', 'L3', 'Стики'], ['r3', 'R3', 'Стики'],
    ['create', 'Create', 'Служебные'], ['options', 'Options', 'Служебные'],
    ['touch_click', 'Клик тачпада', 'Служебные'], ['ps', 'PS (удержание)', 'Служебные'],
  ];
  const DOOM_ACTIONS = [
    ['none', 'Ничего'], ['forward', 'Идти вперёд'], ['backward', 'Идти назад'],
    ['turn_left', 'Повернуть влево'], ['turn_right', 'Повернуть вправо'],
    ['strafe_left', 'Стрейф влево'], ['strafe_right', 'Стрейф вправо'],
    ['jump', 'Прыжок (×)'],
    ['fire', 'Огонь (удержание)'], ['use', 'Использовать / открыть'], ['run', 'Бег'],
    ['prev_weapon', 'Предыдущее оружие (L1)'], ['next_weapon', 'Следующее оружие (R1)'],
    ['map', 'Карта (Tab)'], ['confirm', 'Подтвердить (Enter + Y)'],
    ['cancel', 'Отмена / меню (Esc)'], ['accept_fire', 'Огонь + подтвердить (×)'],
    ['close', 'Закрыть DOOM (удержание 1 с)'],
  ];
  const DOOM_LAYOUTS = [['classic', 'Стандарт']];
  // RC8 standard DOOM layout: LS moves/strafes, RS turns, □ fires, × jumps,
  // L1/R1 cycle weapons. Mirrors doom_bindings_classic() in src/model.rs.
  const DOOM_CLASSIC = {
    ls_up: 'forward', ls_down: 'backward', ls_left: 'strafe_left', ls_right: 'strafe_right',
    rs_up: 'none', rs_down: 'none', rs_left: 'turn_left', rs_right: 'turn_right',
    dpad_up: 'forward', dpad_down: 'backward', dpad_left: 'strafe_left', dpad_right: 'strafe_right',
    cross: 'jump', circle: 'cancel', triangle: 'map', square: 'fire',
    l1: 'prev_weapon', r1: 'next_weapon', l2: 'use', r2: 'fire', l3: 'run', r3: 'none',
    create: 'confirm', options: 'cancel', touch_click: 'none', ps: 'close',
  };

  const FALLBACK_SYSTEM = [
    { id: 'minimize_all', label: 'Свернуть все окна' },
    { id: 'restore_all', label: 'Развернуть все окна' },
    { id: 'close_window', label: 'Закрыть окно' },
    { id: 'minimize_window', label: 'Свернуть окно' },
    { id: 'task_view', label: 'Обзор задач' },
    { id: 'screenshot', label: 'Скриншот области' },
    { id: 'volume_up', label: 'Громкость +' },
    { id: 'volume_down', label: 'Громкость −' },
    { id: 'volume_mute', label: 'Выключить звук' },
    { id: 'media_prev', label: 'Предыдущий трек' },
    { id: 'media_next', label: 'Следующий трек' },
    { id: 'media_play_pause', label: 'Воспроизведение / пауза' },
    { id: 'desktop_prev', label: 'Предыдущий рабочий стол' },
    { id: 'desktop_next', label: 'Следующий рабочий стол' },
    { id: 'alt_enter', label: 'Alt+Enter' },
  ];

  const MODE_LABELS = {
    normal: 'Обычный режим',
    handoff: 'Игра: управление у игры',
    paused: 'Пауза',
    passive: 'Пассивный режим',
    mismatch: 'Курсор вне фокуса',
    doom: 'DOOM: управление с геймпада',
  };

  const SCREENS = {
    simple: { title: 'Главная', subtitle: 'Простой режим: основное и готовые преднастройки' },
    gamepad: { title: 'Геймпад', subtitle: 'Схема управления и живой статус' },
    profiles: { title: 'Профили', subtitle: 'Автопереключение по окну под курсором' },
    recommendations: { title: 'Рекомендации', subtitle: 'Готовые раскладки и системные слоты' },
    overlay: { title: 'Оверлей', subtitle: 'Вертикальный столб заряда во всю высоту экрана' },
    system: { title: 'Настройки', subtitle: 'Параметры приложения и обслуживание' },
    logs: { title: 'Журнал', subtitle: 'События сервиса без персональных данных' },
    audio: { title: 'Аудио', subtitle: 'dsm-audio: WAV, FLAC, MP3 и MIDI · воспроизведение, конвертация и экспорт' },
    electronika: { title: 'Электроника', subtitle: 'Карманные LCD-игры: звук, партитура и эффекты' },
    about: { title: 'О программе', subtitle: 'Документация, лицензии и сведения о сборке' },
  };

  const ACTION_TYPES = [
    ['disabled', 'Отключено (Ничего)'],
    ['key', 'Клавиша или сочетание'],
    ['macro', 'Макрос (запись клавиш)'],
    ['mouse', 'Кнопка мыши'],
    ['launch', 'Запуск приложения или ссылки'],
    ['system', 'Системное действие'],
  ];

  const KEY_GROUPS = [
    ['Частые', [13, 27, 9, 32, 8, 46, 65, 67, 68, 69, 70, 81, 82, 83, 84, 86, 87, 88, 90]],
    ['Цифры', [48, 49, 50, 51, 52, 53, 54, 55, 56, 57]],
    ['Навигация', [37, 38, 39, 40, 36, 35, 33, 34, 45]],
    ['F-клавиши', [112, 113, 114, 115, 116, 117, 118, 119, 120, 121, 122, 123]],
  ];

  const VK_NAMES = {
    8: 'Backspace', 9: 'Tab', 13: 'Enter', 16: 'Shift', 17: 'Ctrl', 18: 'Alt', 19: 'Pause', 20: 'CapsLock',
    27: 'Esc', 32: 'Space', 33: 'PageUp', 34: 'PageDown', 35: 'End', 36: 'Home', 37: '←', 38: '↑', 39: '→',
    40: '↓', 45: 'Insert', 46: 'Delete', 91: 'Win', 186: ';', 187: '=', 188: ',', 189: '-', 190: '.', 191: '/',
    192: '`', 219: '[', 220: '\\', 221: ']', 222: "'",
  };

  const PAD_TAGS = {
    l2: { prefix: 'L2' }, r2: { prefix: 'R2' }, l1: { prefix: 'L1' }, r1: { prefix: 'R1' },
    l3: { prefix: 'L3' }, r3: { prefix: 'R3' },
    dpad_up: {}, dpad_down: {}, dpad_left: {}, dpad_right: {},
    triangle: {}, circle: {}, cross: {}, square: {},
    touch_click: {}, create: {}, options: {}, ps: {}, mute: {},
  };

  const OV_DEFAULTS = {
    visible: true, width: 36, opacity: 90, color_percent: 85, color: '#60A5FA', theme: 'auto',
    breathing: true, x: null, y: null, monitor: null, hide_in_games: false,
  };
  const OV_MIN_WIDTH = 10;
  const OV_PRESETS = [['#60A5FA', 'Голубой', 'Lightbar Blue'], ['#34D399', 'Мята', 'Mint'], ['#A78BFA', 'Фиолетовый', 'Violet']];

  const KIND_LABELS = { normal: 'Обычный', browser: 'Браузер', game: 'Игра (handoff)' };
  const KIND_HINTS = {
    normal: 'Обычный профиль: выбирается автоматически, когда окно под курсором совпадает с его правилами.',
    browser: 'Браузер: вкладки переключаются на слое □ — □ + D-pad ←/→ (Ctrl+Shift+Tab / Ctrl+Tab); голые D-pad ←/→ отключены, чтобы случайно не менять вкладки. Остальные готовые сочетания применяются по кнопке в «Рекомендациях».',
    game: 'Игра (handoff): в игре эмуляция мыши и клавиатуры полностью выключается, DualSense остаётся доступен игре. Работают только системные слоты (L3+R3, стрелки + свайпы) и виртуальный HID-геймпад, если он включён.',
  };

  const ICON = {
    info: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="12" cy="12" r="8.5"/><path d="M12 11v5M12 7.8v.1"/></svg>',
    warn: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M12 4l9 15.5H3L12 4Z"/><path d="M12 10v4.5M12 17.2v.1"/></svg>',
    danger: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M8.2 3.5h7.6l4.7 4.7v7.6l-4.7 4.7H8.2l-4.7-4.7V8.2l4.7-4.7Z"/><path d="M12 8v5M12 16v.1"/></svg>',
    violet: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M11 3.5l1.7 4.8 4.8 1.7-4.8 1.7L11 16.5l-1.7-4.8L4.5 10l4.8-1.7L11 3.5Z"/><path d="M18.5 15l.8 2.2 2.2.8-2.2.8-.8 2.2-.8-2.2-2.2-.8 2.2-.8.8-2.2Z"/></svg>',
    arrow: '<svg class="cc-arrow" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M5 12h14M13 6l6 6-6 6"/></svg>',
    check: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M5 12.5l4.5 4.5L19 7.5"/></svg>',
    copy: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="8.5" y="8.5" width="11" height="11" rx="2.5"/><path d="M15.5 8.5V6.5a2 2 0 0 0-2-2h-7a2 2 0 0 0-2 2v7a2 2 0 0 0 2 2h2"/></svg>',
    move: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M12 3v18M3 12h18M12 3l-3 3M12 3l3 3M12 21l-3-3M12 21l3-3M3 12l3-3M3 12l3 3M21 12l-3-3M21 12l-3 3"/></svg>',
    refresh: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M20 11a8 8 0 0 0-14.6-4.6L4 8M4 5v3h3M4 13a8 8 0 0 0 14.6 4.6L20 16M20 19v-3h-3"/></svg>',
  };

  /* ---------------------------------------------------------------------- *
   *  Global state
   * ---------------------------------------------------------------------- */
  const state = {
    token: '',
    sessionExpired: false,
    booted: false,
    bootError: null,
    screen: 'gamepad',
    version: '',
    versionLabel: '',
    config: null,
    save: { status: 'saved', at: null, path: '', default_path: '', error: null },
    display: null,
    recommendations: [],
    catalog: { sources: [], system: [] },
    logs: [],
    logsError: null,
    logFilter: 'all',
    live: null,
    liveError: false,
    selectedSource: 'cross',
    selectedProfileId: null,
    profileSearch: '',
    confirmDeleteId: null,
    recBusyId: null,
    profileBusy: false,
    enabledBusy: false,
    // DOOM secret mode
    doomBusy: '',
    doomActionError: '',
    _doomPhase: undefined,
    _doomSig: '',
    // save engine
    saving: false,
    saveError: null,
    saveErrorSeq: -1,
    editSeq: 0,
    ackedSeq: 0,
    lastSyncedJSON: '',
    saveTimer: null,
    _cfgSeq: null,
    _cfgSyncBusy: false,
    // key capture
    keyCapture: false,
    captureError: '',
    // macro recording (mutually exclusive with single-key capture)
    macroRec: { active: false, source: null, keyDownAt: 0, lastKeyUpAt: 0, currentVk: 0, currentDown: false },
    // retro splash
    _splashLastPhase: undefined,
    _splashActive: false,
    _splashTimer: null,
    // launch drafts
    launchCustom: {},
    launchDraftSrc: null,
    // profile editor
    editorPending: false,
    inspectorPending: false,
    // overlay
    overlayMoveBusy: false,
    testerMoveBusy: false,
    // Windows autostart (HKCU Run) state reported by /api/bootstrap
    autostart: { enabled: false, tray: true, command: '' },
    autostartBusy: false,
    // Optional extensions (bundled swipe-keypad stays disabled until enabled)
    extensions: [],
    extBusyId: '',
    _extSig: '',
    // Modular auto-updater state (main app, extensions from the signed manifest, HID driver)
    updates: null,
    _updSig: '',
    updCheckBusy: false,
    updBusyId: '',
    updInstallAllBusy: false,
    deepLink: '',
    // Battery health telemetry (0.2.10-rc1): local stats + external residual capacity
    batteryHealth: null,
    batteryBusy: false,
    _battSig: '',
    batteryHistory: null,
    _battHistBusy: false,
    // 0.2.10-rc4: local Steam wallpaper (opt-in)
    steamWallpaper: null,
    _steamBusy: false,
    // 0.2.11: custom wallpaper (GIF/SVG/JPEG/PNG) + 10 h / secret-code unlock
    wallpaper: null,
    cwpBusy: false,
    _cwpBlobUrl: '',
    _cwpUrlSig: '',
    _cwpTimer: null,
    _cwpMessage: '',
    _cwpMessageAt: 0,
    // Entitlement provider status (edition-aware; default build is unlocked)
    license: null,
    // 0.2.10-rc8: About / Credit screen payload (bundled docs, offline)
    audio: null,
    audioBusy: false,
    audioPollTimer: null,
    audioMessage: '',
    // 0.2.13-beta.3: Tempo Reader / tempo-locked layer status
    music: null,
    musicBusy: false,
    _musicRefreshing: false,
    musicMessage: '',
    musicMessageAt: 0,
    mdMessage: '',
    mdMessageAt: 0,
    studio: null,
    studioBusy: false,
    _studioRefreshing: false,
    studioMessage: '',
    studioMessageAt: 0,
    ambient: null,
    waiting: null,
    genBusy: false,
    _genRefreshing: false,
    genMessage: '',
    genMessageAt: 0,
    surround: null,
    surroundBusy: false,
    _surroundRefreshing: false,
    surroundMessage: '',
    surroundMessageAt: 0,
    about: null,
    aboutLoading: false,
    aboutError: '',
    // 0.2.10-rc3: SOS find-gamepad locator, gamepad diagram signature
    locator: { active: false, remaining_ms: 0 },
    findBusy: false,
    _padSig: '',
    // UI modes (simple / advanced) + mouse driver status
    advScreen: 'gamepad',
    uiSwitching: false,
    undoRec: null,
    undoBusy: false,
    _simpleBuilt: false,
    // 0.2.6 information architecture: active System tab and profile editor tab.
    sysTab: 'input',
    peTab: 'main',
    sttCfg: null,
    sttBusy: false,
    sttLoading: false,
    sttError: null,
    sttShellConfirm: false,
    swipeCfg: null,
    swipeBusy: false,
    swipeLoading: false,
    swipeError: null,
    // Inspector: state of the collapsible "Другие действия" section
    inspMoreOpen: false,
    _inspSrc: '',
    // system / relocate
    relocatePath: '',
    relocateError: '',
    relocateConfirm: false,
    browseBusy: false,
    relocateBusy: false,
    trimBusy: false,
    memory: null,
    memoryAt: null,
    // logs
    logsTimer: null,
    // timers & cache signatures
    // live stream
    liveTimer: null,
    liveAbort: null,
    _liveMode: 'idle', // idle | stream
    _prevLinkReady: false,
    _lastTransport: 'usb',
    _skipHudOnce: true,
    hudTimer: null,
    hudTimer2: null,
    focusTimer: null,
    _liveSig: '',
    _bannerSig: '',
    _logsSig: '',
    _pressedSig: '',
    _gpSelSig: '',
    _activeId: undefined,
    _activeManual: undefined,
    _activeProfileSig: '',
    _profActiveSig: '',
  };

  let saveLoop = null;
  const darkMq = window.matchMedia('(prefers-color-scheme: dark)');

  /* ---------------------------------------------------------------------- *
   *  Small utilities
   * ---------------------------------------------------------------------- */
  function $(sel, root) { return (root || document).querySelector(sel); }
  function $$(sel, root) { return Array.prototype.slice.call((root || document).querySelectorAll(sel)); }
  function esc(v) {
    return String(v == null ? '' : v).replace(/[&<>"']/g, function (c) {
      return c === '&' ? '&amp;' : c === '<' ? '&lt;' : c === '>' ? '&gt;' : c === '"' ? '&quot;' : '&#39;';
    });
  }
  const escAttr = esc;
  function clone(v) { try { return structuredClone(v); } catch (_) { return JSON.parse(JSON.stringify(v)); } }
  function clamp(n, a, b) { n = Number(n); if (!isFinite(n)) return a; return Math.min(b, Math.max(a, n)); }
  function clampInt(n, a, b) { return Math.round(clamp(n, a, b)); }
  function setText(el, text) { if (el && el.textContent !== String(text)) el.textContent = String(text); }
  function num(v, def) { const n = Number(v); return isFinite(n) ? n : def; }
  function fmtNum(v, digits) { const n = Number(v); return (isFinite(n) ? n : 0).toFixed(digits).replace('.', ','); }
  function prefersReducedMotion() { try { return window.matchMedia('(prefers-reduced-motion: reduce)').matches; } catch (_) { return false; } }
  function plural(n, forms) {
    const a = Math.abs(n) % 100, b = a % 10;
    if (a > 10 && a < 20) return forms[2];
    if (b > 1 && b < 5) return forms[1];
    if (b === 1) return forms[0];
    return forms[2];
  }
  function shortTime(at) {
    if (!at) return '';
    const m = /^(\d{1,2}:\d{2})/.exec(String(at));
    return m ? m[1] : '';
  }
  function clockNow() {
    const d = new Date();
    const p = function (n) { return String(n).padStart(2, '0'); };
    return p(d.getHours()) + ':' + p(d.getMinutes()) + ':' + p(d.getSeconds());
  }
  function normalizeHex(color) {
    const s = String(color || '').trim();
    return /^#[0-9a-fA-F]{6}$/.test(s) ? s.toUpperCase() : '#60A5FA';
  }

  async function copyText(text) {
    try {
      if (navigator.clipboard && navigator.clipboard.writeText) { await navigator.clipboard.writeText(text); return true; }
    } catch (_) { /* fall through */ }
    try {
      const ta = document.createElement('textarea');
      ta.value = text;
      ta.setAttribute('readonly', '');
      ta.className = 'sr-only';
      document.body.appendChild(ta);
      ta.select();
      const ok = document.execCommand('copy');
      ta.remove();
      return ok;
    } catch (_) { return false; }
  }

  function makeToast(msg, kind, ms) {
    const host = $('#toasts'); if (!host) return;
    const el = document.createElement('div');
    el.className = 'toast toast-' + (kind || 'info');
    el.setAttribute('role', kind === 'error' ? 'alert' : 'status');
    const dot = document.createElement('span'); dot.className = 'toast-dot'; dot.setAttribute('aria-hidden', 'true');
    const txt = document.createElement('span'); txt.textContent = String(msg);
    el.appendChild(dot); el.appendChild(txt);
    host.appendChild(el);
    while (host.children.length > 4) host.removeChild(host.firstElementChild);
    setTimeout(function () {
      el.classList.add('is-leaving');
      setTimeout(function () { if (el.parentNode) el.parentNode.removeChild(el); }, 220);
    }, ms || 4200);
  }

  /* ---------------------------------------------------------------------- *
   *  Catalog
   * ---------------------------------------------------------------------- */
  function mergeCatalog(cat) {
    const inSrc = cat && Array.isArray(cat.sources) ? cat.sources : [];
    const inSys = cat && Array.isArray(cat.system) ? cat.system : [];
    const fbSrc = new Map(FALLBACK_SOURCES.map(function (s) { return [s.id, s]; }));
    const src = []; const seen = new Set();
    for (const s of inSrc) {
      if (!s || !s.id || seen.has(s.id)) continue;
      const fb = fbSrc.get(s.id) || {};
      src.push({ id: String(s.id), label: s.label || fb.label || String(s.id), group: s.group || fb.group || 'Прочее', kind: s.kind || fb.kind || 'button' });
      seen.add(s.id);
    }
    for (const s of FALLBACK_SOURCES) if (!seen.has(s.id)) { src.push(Object.assign({}, s)); seen.add(s.id); }
    const fbSys = new Map(FALLBACK_SYSTEM.map(function (s) { return [s.id, s]; }));
    const sys = []; const sysSeen = new Set();
    for (const s of inSys) {
      if (!s) continue;
      const id = typeof s === 'string' ? s : s.id;
      if (!id || sysSeen.has(id)) continue;
      const fb = fbSys.get(id) || {};
      const label = typeof s === 'string' ? (fb.label || s) : (s.label || fb.label || id);
      sys.push({ id: String(id), label: String(label) });
      sysSeen.add(id);
    }
    for (const s of FALLBACK_SYSTEM) if (!sysSeen.has(s.id)) { sys.push(Object.assign({}, s)); sysSeen.add(s.id); }
    state.catalog = { sources: src, system: sys };
  }
  function sourcesList() { return (state.catalog && state.catalog.sources) || []; }
  function systemList() { return (state.catalog && state.catalog.system) || []; }
  function sourceMeta(id) {
    const found = sourcesList().find(function (s) { return s.id === id; });
    return found || { id: id, label: id, group: '', kind: 'button' };
  }
  function sourceLabel(id) {
    const found = sourcesList().find(function (s) { return s.id === id; });
    return found ? found.label : String(id);
  }
  function systemLabel(name) {
    const found = systemList().find(function (s) { return s.id === name; });
    return found ? found.label : String(name);
  }

  /* ---------------------------------------------------------------------- *
   *  Config helpers
   * ---------------------------------------------------------------------- */
  function profiles() { return (state.config && Array.isArray(state.config.profiles)) ? state.config.profiles : []; }
  function profileById(id) { return profiles().find(function (p) { return p.id === id; }) || null; }
  function activeProfile() {
    const list = profiles();
    const d = state.display;
    if (!d) return list[0] || null;
    return list.find(function (p) { return p.id === d.active_profile; }) || null;
  }
  function getBinding(profile, source) {
    const a = profile && profile.bindings ? profile.bindings[source] : null;
    return (a && typeof a === 'object' && a.type) ? a : { type: 'disabled' };
  }
  function setBinding(source, action) {
    const p = activeProfile();
    if (!p) return false;
    if (!p.bindings || typeof p.bindings !== 'object') p.bindings = {};
    p.bindings[source] = action;
    return true;
  }
  function profileSig() {
    return JSON.stringify(profiles().map(function (p) { return [p.id, p.name, p.enabled]; }));
  }
  function isPaused() { return !!(state.display && state.display.mode === 'paused'); }
  function modeLabel(mode) { return MODE_LABELS[mode] || ('Режим: ' + mode); }

  function padShape() {
    const s = state.config && state.config.app && state.config.app.pad_shape;
    return PAD_SHAPES.indexOf(s) >= 0 ? s : 'neutral';
  }
  function effectivePadShape() {
    const pm = state.display && state.display.pad_mode;
    const s = pm && pm.effective;
    return PAD_SHAPES.indexOf(s) >= 0 ? s : padShape();
  }
  function effectiveSimplePadKind() {
    return effectivePadShape() === 'xbox' ? 'xbox_wireless' : 'dualsense';
  }
  function applyPadShape(refreshLive) {
    const shape = effectivePadShape();
    const pm = state.display && state.display.pad_mode;
    const activeVal = (pm && pm.auto_mode) ? 'auto' : shape;
    // Advanced (#pad-wrap) and Simple (#simple-pad-wrap) share the same live
    // photo/vector skins and the same Auto / Neutral / DualSense / Xbox switch.
    $$('.pad-wrap').forEach(function (wrap) {
      if (wrap.dataset.shape !== shape) wrap.dataset.shape = shape;
    });
    $$('#pad-shape-seg [data-pad-shape], #simple-pad-shape-seg [data-pad-shape]').forEach(function (b) {
      const on = b.dataset.padShape === activeVal;
      b.classList.toggle('is-active', on);
      b.setAttribute('aria-pressed', on ? 'true' : 'false');
    });
    // Keep the selected highlight in sync on all skins (and Xbox aux zones).
    $$('#pad-wrap [data-source]').forEach(function (el) {
      el.classList.toggle('is-selected', el.dataset.source === state.selectedSource);
    });
    if (refreshLive !== false && state.live) updateLiveDom();
  }

  // RC9.8: pad mode status panel (localized directly so dynamic values stay clean in EN).
  function pmL(ru, en) { return uiLang() === 'en' ? en : ru; }
  // Translate a short dynamic label (e.g. "ЛКМ удерж.") through the EN dictionary.
  function enTr(s) {
    const text = String(s == null ? '' : s);
    if (uiLang() !== 'en') return text;
    try {
      return (window.DSM_I18N && typeof window.DSM_I18N.t === 'function') ? window.DSM_I18N.t(text) : text;
    } catch (_) { return text; }
  }
  function padShapeLabel(shape) {
    if (shape === 'xbox') return 'Xbox';
    if (shape === 'neutral') return pmL('Нейтральный', 'Neutral');
    return 'DualSense';
  }
  function setIfDiff(el, txt) { if (el && el.textContent !== txt) el.textContent = txt; }
  function syncPadModePanel() {
    const panel = $('#pad-mode-panel'); if (!panel) return;
    const pm = state.display && state.display.pad_mode;
    const cb = $('#pad-remember-toggle');
    const cbSimple = $('#simple-pad-remember');
    const remember = pm ? pm.remember_choice !== false : (!state.config || !state.config.app || state.config.app.pad_remember_choice !== false);
    if (cb && cb.checked !== remember) cb.checked = remember;
    if (cbSimple && cbSimple.checked !== remember) cbSimple.checked = remember;
    const eff = pm && pm.effective ? pm.effective : effectivePadShape();
    const src = pm && pm.source ? pm.source : 'manual_saved';
    const srcLabel = src === 'auto_hid' ? pmL('авто по HID-устройству', 'auto from HID device')
      : src === 'auto_session' ? pmL('авто (на этот сеанс)', 'auto (this session)')
      : src === 'auto_last' ? pmL('авто — последний выбор до подключения', 'auto — last choice until device connects')
      : src === 'manual_session' ? pmL('вручную, только на этот сеанс', 'manual, this session only')
      : pmL('вручную, сохранено', 'manual, saved');
    setIfDiff($('#pad-mode-status'), pmL('Режим: ', 'Mode: ') + padShapeLabel(eff) + ' · ' + srcLabel);

    const h = pm && pm.hid;
    if (h && h.connected) {
      const ids = 'VID ' + (h.vid || '—') + ' · PID ' + (h.pid || '—');
      const extraProd = (h.product && h.product !== h.name) ? (' · ' + h.product) : '';
      const infTxt = h.inf ? h.inf : pmL('не найден', 'not found');
      setIfDiff($('#pad-mode-hid'), pmL('Устройство: ', 'Device: ') + (h.name || '') + ' (' + ids + ')' + extraProd + ' · INF ' + infTxt + (h.service ? ' · ' + h.service : ''));
    } else {
      setIfDiff($('#pad-mode-hid'), pmL('HID-геймпад сейчас не подключён — в режиме «Авто» тип включится по VID/PID и INF при подключении.', 'No HID gamepad connected right now — Auto mode activates from VID/PID and INF when one connects.'));
    }

    const b = pm && pm.bridge;
    const layoutName = b && b.layout === 'generic'
      ? pmL('универсальный HID Game Pad (16 кнопок, 6 осей)', 'universal HID Game Pad (16 buttons, 6 axes)')
      : pmL('Logitech RumblePad 2 (совместимый HID с вибрацией)', 'Logitech RumblePad 2 (compatible HID with rumble)');
    if (b && b.enabled) {
      setIfDiff($('#pad-mode-bridge'), pmL('Виртуальный HID-мост включён. Windows видит: ', 'Virtual HID bridge on. Windows sees: ') + layoutName + pmL('. Для точного VID/PID Sony/Xbox в системе нужен отдельный подписанный драйвер.', '. Exact Sony/Xbox VID/PID in Windows requires a separate signed driver.'));
    } else {
      setIfDiff($('#pad-mode-bridge'), pmL('Виртуальный HID-мост выключен — переключатель применяет логику семейства и схему.', 'Virtual HID bridge is off — the switch applies family logic and layout.'));
    }
    setIfDiff($('#pad-mode-touch'), pm && pm.touchpad_enabled
      ? pmL('Логика тачпада включена (жесты и клик обрабатываются).', 'Touchpad logic is on (gestures and click handled).')
      : pmL('Логика тачпада отключена для этого семейства (как у геймпада без тачпада).', 'Touchpad logic is off for this family (like a gamepad without a touchpad).'));
    // Mirror the same facts into the Simple screen panel.
    [['pad-mode-status', 'simple-pad-mode-status'], ['pad-mode-hid', 'simple-pad-mode-hid'],
     ['pad-mode-bridge', 'simple-pad-mode-bridge'], ['pad-mode-touch', 'simple-pad-mode-touch']].forEach(function (pair) {
      const a = $('#' + pair[0]), s = $('#' + pair[1]);
      if (a && s && s.textContent !== a.textContent) s.textContent = a.textContent;
    });
  }
  function syncPadModeUi() {
    const pm = state.display && state.display.pad_mode;
    const sig = pm ? (pm.effective + '|' + pm.auto_mode) : '';
    if (state._padUiSig !== sig) {
      state._padUiSig = sig;
      applyPadShape(false);
    }
    syncPadModePanel();
  }

  function currentPadModeSelection() {
    const pm = state.display && state.display.pad_mode;
    if (pm) return pm.auto_mode ? 'auto' : pm.effective;
    return padShape();
  }
  async function setPadMode(mode, rememberOverride) {
    if (state._padModeBusy || !state.config) return;
    const cb = uiMode() === 'simple'
      ? ($('#simple-pad-remember') || $('#pad-remember-toggle'))
      : ($('#pad-remember-toggle') || $('#simple-pad-remember'));
    const remember = rememberOverride != null ? !!rememberOverride : (cb ? !!cb.checked : true);
    state._padModeBusy = true;
    try {
      const res = await api('/api/pad-mode', { method: 'POST', body: { mode: mode, remember: remember } });
      if (res && res.config && res.config.app) {
        const a = res.config.app;
        state.config.app.pad_shape = a.pad_shape;
        state.config.app.pad_auto_mode = a.pad_auto_mode;
        state.config.app.pad_remember_choice = a.pad_remember_choice;
        state.config.app.legacy_gamepad = a.legacy_gamepad;
        state.config.app.legacy_gamepad_emulation = a.legacy_gamepad_emulation;
      }
      if (res && res.pad_mode && state.display) state.display.pad_mode = res.pad_mode;
      if (res && res.save) state.save = res.save;
      state._padUiSig = '';
      syncPadModeUi();
      makeToast(remember
        ? pmL('Режим «' + padShapeLabel(res.pad_mode.effective) + '» применён и сохранён.', 'Mode “' + padShapeLabel(res.pad_mode.effective) + '” applied and saved.')
        : pmL('Режим «' + padShapeLabel(res.pad_mode.effective) + '» применён только на этот сеанс.', 'Mode “' + padShapeLabel(res.pad_mode.effective) + '” applied for this session only.'), 'success', 2600);
    } catch (e) {
      makeToast(pmL('Не удалось переключить режим геймпада: ', 'Could not switch gamepad mode: ') + ((e && e.message) || e), 'error', 3600);
      syncPadModeUi();
    } finally {
      state._padModeBusy = false;
    }
  }

  function parseRules(text) {
    const out = []; const seen = new Set();
    String(text || '').split(/\r?\n/).forEach(function (line) {
      if (out.length >= 64) return;
      const v = line.trim().toLowerCase();
      if (v && !seen.has(v)) { seen.add(v); out.push(v); }
    });
    return out;
  }

  /* ---------------------------------------------------------------------- *
   *  Action descriptions
   * ---------------------------------------------------------------------- */
  function keyName(vk) {
    vk = Number(vk) || 0;
    if (vk >= 65 && vk <= 90) return String.fromCharCode(vk);
    if (vk >= 48 && vk <= 57) return String.fromCharCode(vk);
    if (vk >= 112 && vk <= 123) return 'F' + (vk - 111);
    if (vk >= 96 && vk <= 105) return 'Num ' + (vk - 96);
    return VK_NAMES[vk] || ('VK ' + vk);
  }
  function chordString(vk, mods) {
    const order = [['ctrl', 'Ctrl'], ['shift', 'Shift'], ['alt', 'Alt'], ['win', 'Win']];
    const list = Array.isArray(mods) ? mods : [];
    const parts = [];
    order.forEach(function (m) { if (list.indexOf(m[0]) >= 0) parts.push(m[1]); });
    parts.push(keyName(vk));
    return parts.join('+');
  }
  function mouseLabel(b) { return b === 'right' ? 'ПКМ' : b === 'middle' ? 'СКМ' : 'ЛКМ'; }
  function basenameOf(t) {
    if (!t) return '';
    const s = String(t).replace(/[\\/]+$/, '');
    const parts = s.split(/[\\/]/);
    return parts[parts.length - 1] || s;
  }
  function launchTargetLabel(t) {
    if (!t) return 'не задано';
    if (t === 'telegram') return 'Telegram';
    if (t === 'steam') return 'Steam';
    return String(t);
  }
  function macroStepLabel(step) {
    if (!step) return '';
    return chordString(Number(step.vk) || 0, step.mods);
  }
  function macroSummary(a, maxSteps) {
    const steps = Array.isArray(a && a.steps) ? a.steps : [];
    if (!steps.length) return 'Макрос (пусто)';
    const lim = maxSteps || 3;
    const parts = steps.slice(0, lim).map(macroStepLabel);
    if (steps.length > lim) parts.push('…');
    return parts.join(' → ');
  }
  function describeAction(a) {
    if (!a || !a.type || a.type === 'disabled') return 'Ничего';
    switch (a.type) {
      case 'key': return chordString(a.vk, a.mods);
      case 'macro': {
        const steps = Array.isArray(a.steps) ? a.steps : [];
        if (!steps.length) return 'Макрос (пусто)';
        return 'Макрос: ' + macroSummary(a, 3) + ' · ' + steps.length + ' ' + plural(steps.length, ['шаг', 'шага', 'шагов']);
      }
      case 'mouse': return mouseLabel(a.button) + (a.mode === 'hold' ? ' (удержание)' : ' (нажатие)');
      case 'launch': return 'Запуск: ' + launchTargetLabel(a.target);
      case 'system': return systemLabel(a.name);
      default: return String(a.type);
    }
  }
  function shortAction(a) {
    if (!a || !a.type || a.type === 'disabled') return 'Ничего';
    switch (a.type) {
      case 'key': return chordString(a.vk, a.mods);
      case 'macro': {
        const steps = Array.isArray(a.steps) ? a.steps : [];
        return steps.length ? ('Макрос · ' + steps.length + ' ' + plural(steps.length, ['шаг', 'шага', 'шагов'])) : 'Макрос (пусто)';
      }
      case 'mouse': return mouseLabel(a.button) + (a.mode === 'hold' ? ' удерж.' : '');
      case 'launch':
        if (a.target === 'telegram') return 'Telegram';
        if (a.target === 'steam') return 'Steam';
        return basenameOf(a.target) || 'не задано';
      case 'system': return systemLabel(a.name);
      default: return String(a.type);
    }
  }
  function presetOf(action) {
    const t = action && action.target;
    if (t === 'telegram') return 'telegram';
    if (t === 'steam') return 'steam';
    return 'custom';
  }
  function keyOptionsHtml(vk) {
    const known = new Set();
    KEY_GROUPS.forEach(function (g) { g[1].forEach(function (k) { known.add(k); }); });
    let html = '';
    if (!vk) html += '<option value="" selected disabled>Выберите клавишу…</option>';
    if (vk && !known.has(vk)) html += '<option value="' + vk + '" selected>' + esc(keyName(vk)) + ' (текущая)</option>';
    KEY_GROUPS.forEach(function (g) {
      html += '<optgroup label="' + escAttr(g[0]) + '">';
      g[1].forEach(function (k) {
        html += '<option value="' + k + '"' + (k === vk ? ' selected' : '') + '>' + esc(keyName(k)) + '</option>';
      });
      html += '</optgroup>';
    });
    return html;
  }

  /* ---------------------------------------------------------------------- *
   *  API + session
   * ---------------------------------------------------------------------- */
  async function api(path, opts) {
    opts = opts || {};
    const method = opts.method || 'GET';
    const headers = { 'X-DSM-Token': state.token || '' };
    const init = { method: method, headers: headers, cache: 'no-store', credentials: 'omit' };
    if (opts.keepalive) init.keepalive = true;
    if (opts.body !== undefined) {
      headers['Content-Type'] = 'application/json';
      init.body = JSON.stringify(opts.body);
    }
    let res;
    try {
      res = await fetch(path, init);
    } catch (_) {
      const e = new Error('Нет связи с сервисом');
      e.network = true;
      throw e;
    }
    if (res.status === 401) {
      sessionExpired();
      const e = new Error('Сессия устарела');
      e.unauthorized = true;
      throw e;
    }
    let data = null;
    try { data = await res.json(); } catch (_) { data = null; }
    if (!res.ok) {
      const e = new Error((data && data.error) || ('Ошибка сервиса (HTTP ' + res.status + ')'));
      e.status = res.status; e.data = data;
      throw e;
    }
    if (data && data.ok === false) {
      const e = new Error(data.error || 'Операция не выполнена');
      e.data = data; e.status = res.status;
      throw e;
    }
    return data || {};
  }

  function stopAllTimers() {
    stopLiveLoop();
    stopAudioPolling();
    clearTimeout(state.saveTimer); state.saveTimer = null;
    stopLogPolling();
    if (state.focusTimer) { clearInterval(state.focusTimer); state.focusTimer = null; }
    if (state.keyCapture) stopCapture();
    if (state.macroRec && state.macroRec.active) stopMacroRecording({ silent: true });
    stopOnboardingTimers();
    cancelLinkFlow();
    clearFlipClasses();
    hideHudNow();
  }
  function sessionExpired() {
    if (state.sessionExpired) return;
    state.sessionExpired = true;
    stopAllTimers();
    hideBootOverlay();
    const ov = $('#auth-overlay');
    if (ov) ov.hidden = false;
  }

  /* ---------------------------------------------------------------------- *
   *  Save engine (debounce 350 ms, race-safe)
   * ---------------------------------------------------------------------- */
  function mergeSave(prev, incoming) {
    const base = prev || {};
    const inc = incoming || {};
    return {
      status: inc.status || base.status || 'saved',
      at: inc.at !== undefined ? inc.at : (base.at != null ? base.at : null),
      path: inc.path || base.path || '',
      default_path: inc.default_path || base.default_path || '',
      error: inc.error !== undefined ? inc.error : (base.error != null ? base.error : null),
    };
  }
  function normalizeSave(inc, prev) { return mergeSave(prev, inc); }

  function computeSaveState() {
    if (state.saveError) {
      return { kind: 'error', text: 'Ошибка сохранения', title: state.saveError + '. Нажмите, чтобы повторить.' };
    }
    const sv = state.save || {};
    if (state.saving || state.editSeq !== state.ackedSeq || state.saveTimer) {
      return { kind: 'saving', text: 'Сохранение…', title: 'Изменения записываются в файл настроек' };
    }
    if (sv.status === 'saving') return { kind: 'saving', text: 'Сохранение…', title: 'Сервис сохраняет настройки' };
    if (sv.status === 'error') {
      return { kind: 'error', text: 'Ошибка сохранения', title: (sv.error || 'Не удалось записать файл настроек') + '. Нажмите, чтобы повторить.' };
    }
    const at = shortTime(sv.at);
    return {
      kind: 'saved',
      text: at ? ('Сохранено ' + at) : 'Сохранено',
      title: sv.path ? ('Файл настроек: ' + sv.path) : 'Настройки сохранены',
    };
  }
  function updateSavePill() {
    const pill = $('#save-pill'); if (!pill) return;
    const s = computeSaveState();
    pill.dataset.state = s.kind;
    setText($('#save-text'), s.text);
    pill.title = s.title;
    pill.setAttribute('aria-label', 'Сохранение настроек: ' + s.text + (s.kind === 'error' ? '. Нажмите, чтобы повторить.' : ''));
  }

  function kickSave(delay) {
    clearTimeout(state.saveTimer);
    state.saveTimer = setTimeout(function () {
      state.saveTimer = null;
      if (!state.booted || state.sessionExpired) return;
      if (!saveLoop) saveLoop = runSaveLoop().finally(function () { saveLoop = null; });
    }, Math.max(0, delay || 0));
  }
  function scheduleSave() {
    if (!state.booted || state.sessionExpired) return;
    state.editSeq++;
    state.saveError = null;
    updateSavePill();
    kickSave(SAVE_DEBOUNCE_MS);
  }
  function forceSave() {
    if (!state.booted || state.sessionExpired) return;
    state.saveError = null; state.saveErrorSeq = -1; state.lastSyncedJSON = '';
    updateSavePill();
    kickSave(0);
  }
  function flushSaveNow() {
    clearTimeout(state.saveTimer); state.saveTimer = null;
    if (!state.booted || state.sessionExpired || !state.config) return Promise.resolve();
    if (!saveLoop) saveLoop = runSaveLoop().finally(function () { saveLoop = null; });
    return saveLoop;
  }
  async function runSaveLoop() {
    while (!state.sessionExpired && state.booted && state.config) {
      const payload = JSON.stringify(state.config);
      if (!state.saveError && payload === state.lastSyncedJSON) {
        // Local edits cancelled each other out: nothing to send, mark them acknowledged.
        state.ackedSeq = state.editSeq;
        break;
      }
      if (state.saveError && state.saveErrorSeq === state.editSeq) break;
      const seq = state.editSeq;
      state.saving = true;
      updateSavePill();
      let resp;
      try {
        resp = await api('/api/config', { method: 'PUT', body: state.config });
      } catch (err) {
        state.saving = false;
        if (err.unauthorized) { updateSavePill(); break; }
        state.saveError = err.message || 'Не удалось сохранить настройки';
        state.saveErrorSeq = state.editSeq;
        updateSavePill();
        makeToast('Не удалось сохранить настройки: ' + state.saveError, 'error', 6500);
        break;
      }
      state.saving = false;
      if (resp.save) state.save = mergeSave(state.save, resp.save);
      if (typeof resp.cfg_seq === 'number') state._cfgSeq = resp.cfg_seq;
      // The response describes what the server now stores, even if the user
      // edited again while this request was in flight. Track it on every
      // response so the "cancelled out" shortcut below compares against the
      // real server state: otherwise a quick A->B->A toggle (Light->Dark,
      // EN->RU) sees local == pre-request snapshot, skips the follow-up PUT
      // and leaves B on disk — the next reload/external sync then flips the
      // UI back to B (this was a real A->B->A save loss and a RU<->EN flip).
      state.lastSyncedJSON = resp.config ? JSON.stringify(resp.config) : payload;
      if (seq === state.editSeq) {
        if (resp.config) state.config = resp.config;
        state.ackedSeq = seq;
        state.saveError = null;
        if (resp.config) onServerConfigAdopted({ origin: 'save' });
      }
      updateSavePill();
      await Promise.resolve();
      if (seq === state.editSeq && state.editSeq === state.ackedSeq && !state.saveError) break;
    }
    updateSavePill();
  }

  /* ---------------------------------------------------------------------- *
   *  Focus heartbeat (/api/ui/focus)
   * ---------------------------------------------------------------------- */
  function sendFocus(focused) {
    if (state.sessionExpired || !state.token) return;
    try {
      fetch('/api/ui/focus', {
        method: 'POST',
        keepalive: true,
        credentials: 'omit',
        cache: 'no-store',
        headers: { 'X-DSM-Token': state.token, 'Content-Type': 'application/json' },
        body: JSON.stringify({ focused: !!focused }),
      }).then(function (res) { if (res.status === 401) sessionExpired(); }).catch(function () {});
    } catch (_) { /* ignore */ }
  }
  function startFocusHeartbeat() {
    stopFocusHeartbeat(false);
    if (state.sessionExpired || !state.token) return;
    if (document.visibilityState === 'visible' && document.hasFocus()) {
      sendFocus(true);
      state.focusTimer = setInterval(function () {
        if (state.sessionExpired) return;
        if (document.visibilityState === 'visible' && document.hasFocus()) sendFocus(true);
      }, FOCUS_HEARTBEAT_MS);
    }
  }
  function stopFocusHeartbeat(sendFalse) {
    if (state.focusTimer) { clearInterval(state.focusTimer); state.focusTimer = null; }
    if (sendFalse) sendFocus(false);
  }

  /* ---------------------------------------------------------------------- *
   *  Theme
   * ---------------------------------------------------------------------- */
  function syncThemeControlsUi(pref, resolved) {
    const p = pref || ((state.config && state.config.app && state.config.app.ui_theme) || 'auto');
    const r = resolved || ((p === 'dark' || p === 'light') ? p : (darkMq.matches ? 'dark' : 'light'));
    $$('#ob-theme-seg [data-ob-theme]').forEach(function (b) {
      const on = b.dataset.obTheme === p;
      b.classList.toggle('is-active', on);
      b.setAttribute('aria-pressed', on ? 'true' : 'false');
    });
    $$('#hdr-theme-seg [data-hdr-theme]').forEach(function (b) {
      const mode = b.dataset.hdrTheme;
      const on = mode === p;
      const resolvedMark = mode === r && mode !== 'auto';
      b.classList.toggle('is-active', on);
      b.classList.toggle('is-resolved', resolvedMark);
      b.setAttribute('aria-pressed', on ? 'true' : 'false');
      if (mode === 'auto') {
        const rtxt = r === 'light' ? 'светлая' : 'тёмная';
        b.title = 'Авто — как в системе (сейчас ' + rtxt + ' тема)';
        b.setAttribute('aria-label', 'Авто — как в системе, сейчас ' + rtxt + ' тема');
      }
    });
    const seg = $('#hdr-theme-seg');
    if (seg) {
      seg.dataset.themePref = p;
      seg.dataset.themeResolved = r;
      try {
        localStorage.setItem('dsm-theme-pref', p);
        localStorage.setItem('dsm-theme-resolved', r);
      } catch (_) { /* storage unavailable */ }
      seg.title = p === 'auto'
        ? ('Авто — как в системе: сейчас ' + (r === 'light' ? 'день' : 'ночь'))
        : (r === 'light' ? 'Дневной режим включён' : 'Ночной режим включён');
    }
  }
  function applyTheme() {
    const pref = (state.config && state.config.app && state.config.app.ui_theme) || 'auto';
    const resolved = (pref === 'dark' || pref === 'light') ? pref : (darkMq.matches ? 'dark' : 'light');
    if (document.documentElement.dataset.theme !== resolved) {
      document.documentElement.dataset.theme = resolved;
      // force SVG gradients using CSS variables to re-resolve is automatic; nothing else needed
    }
    try {
      localStorage.setItem('dsm-theme-pref', pref);
      localStorage.setItem('dsm-theme-resolved', resolved);
    } catch (_) { /* storage unavailable: theme-early.js falls back to OS */ }
    syncThemeControlsUi(pref, resolved);
    renderDaypartChip();
    applyClockPalette();
    updateClock(true);
    applyEffectsSettings();
    applySteamWallpaperDom();
  }
  function initThemeEarly() {
    document.documentElement.dataset.theme = darkMq.matches ? 'dark' : 'light';
  }
  function onSystemThemeChange() {
    const pref = (state.config && state.config.app && state.config.app.ui_theme) || 'auto';
    if (pref === 'auto') {
      applyTheme();
      updateOverlayPreview();
      // Keep the Step 1 theme hint and scene in sync with the resolved theme.
      if (ob.active && typeof renderOnboarding === 'function') renderOnboarding();
    }
  }

  /* ---------------------------------------------------------------------- *
   *  Header / connection / pause / banners
   * ---------------------------------------------------------------------- */
  function batteryStateLabel(b) {
    if (!b || !b.state) return 'нет данных';
    if (b.state === 'charging') return 'заряжается';
    if (b.state === 'discharging') return 'разряжается';
    if (b.state === 'charged') return 'заряжен';
    return 'состояние неизвестно';
  }
  function batteryTooltip(b) {
    if (!b) return 'Батарея';
    return 'Батарея: ' + (typeof b.percent === 'number' ? b.percent + '%' : '—') + ' · ' + batteryStateLabel(b);
  }
  function controllerName() {
    const d = state.display || {};
    return (typeof d.controller_name === 'string' && d.controller_name.trim()) ? d.controller_name.trim() : 'DualSense';
  }

  function updateConnectionHeader() {
    const pill = $('#hdr-conn'); if (!pill) return;
    const txt = $('#hdr-conn-text'), batt = $('#hdr-batt'), battText = $('#hdr-batt-text');
    if (state.liveError) {
      pill.dataset.state = 'offline';
      setText(txt, 'Нет связи с сервисом');
      setText(battText, '—');
      if (batt) { batt.dataset.level = 'none'; batt.classList.remove('is-charging'); batt.style.setProperty('--lvl', '0%'); batt.title = 'Нет связи с сервисом'; }
      pill.title = 'Сервис не отвечает на запросы живого статуса. Повторяем попытку каждую секунду.';
      return;
    }
    const d = state.display;
    if (!d) { pill.dataset.state = 'idle'; setText(txt, uiLang() === 'en' ? 'Waiting for data…' : 'Ожидание данных…'); return; }
    const conn = !!d.connected;
    const cn = controllerName();
    const tr = d.transport === 'bluetooth' ? 'Bluetooth' : d.transport === 'usb' ? 'USB' : '';
    if (!conn) {
      pill.dataset.state = 'off';
      setText(txt, uiLang() === 'en' ? (cn + ' not found') : (cn + ' не найден'));
      pill.title = uiLang() === 'en' ? 'Gamepad not connected. Connect DualSense, DualShock 4 or Xbox Wireless Controller via USB or Bluetooth.' : 'Геймпад не подключён. Подключите DualSense, DualShock 4 или Xbox Wireless Controller по USB или Bluetooth.';
    } else if (tr === 'Bluetooth') {
      pill.dataset.state = 'bt';
      setText(txt, cn + ' · Bluetooth');
      pill.title = (d.has_state && d.full_mode === false) ? 'Подключён по Bluetooth в простом режиме' : 'Подключён по Bluetooth';
    } else {
      pill.dataset.state = 'usb';
      setText(txt, cn + ' · ' + (tr || 'подключён'));
      pill.title = 'Подключён по USB';
    }
    const b = d.battery;
    if (batt && battText) {
      if (b && typeof b.percent === 'number' && isFinite(b.percent)) {
        const pct = clampInt(b.percent, 0, 100);
        batt.dataset.level = pct <= 10 ? 'low' : pct <= 20 ? 'mid' : 'ok';
        batt.style.setProperty('--lvl', pct + '%');
        batt.classList.toggle('is-charging', b.state === 'charging');
        const extra = b.state === 'charging' ? ' · зарядка' : b.state === 'charged' ? ' · заряжен' : '';
        setText(battText, pct + '%' + extra);
        batt.title = batteryTooltip(b);
      } else {
        batt.dataset.level = 'none';
        batt.classList.remove('is-charging');
        batt.style.setProperty('--lvl', '0%');
        setText(battText, uiLang() === 'en' ? 'battery —' : 'заряд —');
        batt.title = (conn && tr === 'Bluetooth') ? 'В простом BT-режиме заряд не передаётся' : 'Заряд батареи неизвестен';
      }
    }
  }

  function updatePauseButton() {
    const btn = $('#btn-pause'); if (!btn) return;
    const paused = isPaused();
    btn.setAttribute('aria-pressed', paused ? 'true' : 'false');
    btn.disabled = !!state.enabledBusy || !state.booted;
    setText($('#btn-pause-text'), paused ? 'Продолжить' : 'Пауза');
    btn.title = paused ? 'Возобновить эмуляцию ввода' : 'Приостановить эмуляцию ввода (геймпад остаётся подключён)';
  }

  function updateHeader() {
    updateConnectionHeader();
    updatePauseButton();
    const d = state.display || {};
    setText($('#hdr-prof-name'), d.active_profile_name || d.active_profile || '—');
    const mc = $('#hdr-prof-mode');
    if (mc) {
      mc.textContent = d.manual ? 'вручную' : 'авто';
      mc.dataset.mode = d.manual ? 'manual' : 'auto';
    }
    const chip = $('#hdr-prof');
    if (chip) chip.title = d.active_profile_name
      ? ('Активный профиль: ' + d.active_profile_name + ' (' + (d.manual ? 'выбран вручную' : 'авто по окну') + ')')
      : 'Активный профиль не выбран';
    const path = (state.save && state.save.path) || '';
    setText($('#hdr-path-text'), path ? (path.split(/[\\/]/).pop() || 'config.json') : 'Путь не задан');
    const pb = $('#hdr-path');
    if (pb) {
      pb.title = path ? (path + '\nНажмите, чтобы скопировать путь') : 'Путь к файлу настроек неизвестен';
      pb.disabled = !path;
    }
    setText($('#hdr-version'), state.version ? 'v' + String(state.version).replace(/^v/i, '') + (state.versionLabel ? ' · ' + state.versionLabel : '') : '');
    updateSavePill();
  }

  function displayReasonText(d) {
    if (!d) return '';
    const raw = String(d.reason || d.mode_reason || '').trim();
    if (!raw) return '';
    try {
      if (uiLang() === 'en' && window.DSM_I18N && typeof window.DSM_I18N.t === 'function') {
        const out = window.DSM_I18N.t(raw);
        if (out && out !== raw) return out;
      }
    } catch (_) { /* fall back to the source text */ }
    return raw;
  }
  // Windows input-block explanations. A secure desktop / elevated window is a
  // Windows limitation, not a failure: say what still works and what to do.
  const INJECT_TEXT = {
    secure_desktop: {
      title: 'Защищённый рабочий стол Windows',
      text: 'Открыт запрос UAC или экран блокировки: Windows изолирует ввод, поэтому геймпад сейчас не управляет курсором. Физическая мышь и клавиатура работают. Закройте запрос — управление вернётся само.',
      recent: 'Только что был открыт запрос UAC или экран блокировки — Windows временно изолировала ввод. Сейчас ввод снова работает.',
    },
    elevated_foreground: {
      title: 'Windows не пропускает ввод в это окно',
      text: 'Активное окно запущено от имени администратора — Windows (UIPI) блокирует в него синтетический ввод. Настройки, оверлей и геймпад работают. Перейдите в обычное окно или запустите программу без прав администратора.',
      recent: 'Только что активно было окно от имени администратора — Windows (UIPI) временно не пропускала ввод. Сейчас ввод снова работает.',
    },
    send_error: {
      title: 'Ввод отклонён Windows',
      text: 'SendInput не доставлен (код ошибки — в журнале). Обычно это окно с правами администратора или защита ввода; сервис не обходит ограничение и повторит попытку при следующем действии.',
      recent: 'Только что Windows отклоняла синтетический ввод (UIPI или защита ввода). Сейчас ввод снова доставляется.',
    },
  };
  function injectBlockInfo() {
    const d = state.display || {};
    let reason = d.inject_reason && d.inject_reason !== 'none' ? d.inject_reason : '';
    if (!reason && d.inject_blocked === true) reason = 'send_error';
    if (!reason && d.inject_recent && INJECT_TEXT[d.inject_recent.reason]) {
      // The block already ended: explain briefly what happened.
      return { active: false, recent: true, reason: d.inject_recent.reason };
    }
    return { active: !!reason, recent: false, reason: reason || '' };
  }
  function reasonForUipi() {
    const info = injectBlockInfo();
    const m = INJECT_TEXT[info.reason] || null;
    return {
      active: info.active,
      recent: info.recent,
      reason: info.reason,
      title: m ? m.title : '',
      text: m ? m.text : '',
      recentText: m ? m.recent : '',
    };
  }

  function bannerList() {
    const list = [];
    if (state.liveError) {
      list.push({ id: 'offline', kind: 'danger', title: 'Нет связи с сервисом', text: 'Живой статус недоступен. Повторяем запрос каждую секунду…' });
    }
    const upd = updatesData();
    const onUpdatesView = uiMode() === 'advanced' && state.screen === 'system' && state.sysTab === 'updates';
    if (upd.any_available && !onUpdatesView) {
      const mods = (upd.modules || []).filter(function (m) { return m && m.available && m.installable; });
      const labels = mods.map(function (m) { return updateModuleTitle(m) + (m.latest_version ? ' v' + m.latest_version : ''); }).join(', ');
      const where = uiMode() === 'simple' ? 'карточку обновлений на этом экране' : 'раздел «Обновления»';
      list.push({ id: 'update-available', kind: 'info', title: 'Доступно обновление', text: labels ? (labels + ' — откройте ' + where + '.') : 'Откройте ' + where + '.', action: 'open-updates' });
    }
    const d = state.display;
    if (!d) return list;
    const mode = d.mode || 'normal';
    if (d.dry_run) {
      list.push({ id: 'dryrun', kind: 'info', compact: true, title: 'Проверка (dry-run)', text: 'Ввод не отправляется в Windows. Профили, индикация и оверлей доступны.' });
    }
    // Simple mode already shows "Геймпад не найден" in the hero — no duplicate banner.
    if (d.connected === false && uiMode() !== 'simple') {
      list.push({ id: 'noconn', kind: 'warn', title: uiLang() === 'en' ? (controllerName() + ' not found') : (controllerName() + ' не найден'), text: uiLang() === 'en' ? 'Connect a gamepad via USB or Bluetooth. Settings are available; input is waiting for the controller.' : 'Подключите геймпад по USB или Bluetooth. Настройки доступны, ввод ждёт контроллер.' });
    }
    // Paused is shown once by the amber "Продолжить" button and the hero toggle/badge;
    // a second banner only duplicates the same action and eats the first screen.
    const ac = d.anti_cheat || {};
    const detected = Array.isArray(ac.detected) ? ac.detected.filter(Boolean) : [];
    if (mode === 'passive' || ac.passive) {
      list.push({
        id: 'anticheat', kind: 'danger', title: 'Пассивный режим — обнаружен античит',
        text: (detected.length ? 'Обнаружено: ' + detected.join(', ') + '. ' : '') + 'Ввод отпущен, оверлей скрыт, драйвер мыши не используется. Режим отключится сам, когда античит перестанет работать; обхода нет.',
      });
    } else if (ac.active || detected.length) {
      list.push({
        id: 'anticheat-sendinput', kind: 'warn', title: 'Античит: драйвер мыши отключён, работает SendInput',
        text: (detected.length ? 'Обнаружено: ' + detected.join(', ') + '. ' : '') + 'Обычное управление продолжает работать через стандартный SendInput (политика «Работать через SendInput»).',
      });
    }
    if (mode === 'handoff') {
      list.push({ id: 'handoff', kind: 'violet', title: 'Игра: управление у игры (handoff)', text: 'Эмуляция мыши и клавиатуры выключена, ' + controllerName() + ' остаётся доступен игре; виртуальный HID-геймпад (если включён) продолжает работать. Работают только системные слоты: L3+R3 и стрелки + свайпы.' });
    }
    if (mode === 'mismatch') {
      const cur = d.cursor && d.cursor.exe ? d.cursor.exe : 'окно под курсором';
      const fg = d.foreground && d.foreground.exe ? d.foreground.exe : 'другое окно';
      list.push({
        id: 'mismatch', kind: 'warn', title: 'Курсор над ' + cur + ', фокус в ' + fg,
        text: 'Движение курсора, клики мыши и системные слоты работают. Клавиатурные бинды, макросы, запуск и прокрутка ждут активации окна под курсором (клик мышью или Alt+Tab).',
      });
    }
    if (mode === 'doom') {
      list.push({
        id: 'doom', kind: 'info', title: 'DOOM: геймпад и мышь управляют игрой',
        text: 'Левый стик / D-pad — идти, поворачивать и выбирать пункты меню; правый стик ←→ — стрейф; × — принять / огонь (в меню Enter и Y); ○ или Options — отмена / меню (Esc); □ или L2 — использовать; △ — карта; R2 — огонь; R1 — бег; удержание PS (1 с) — закрыть DOOM. Мышь: обзор, ЛКМ — огонь, ПКМ — использовать, колесо — смена оружия. Геймпад передаёт ввод в DOOM напрямую и работает, даже если окно игры не в фокусе; раскладка настраивается в «Настройки → Системные» (карточка DOOM).',
      });
    }
    if (d.connected && d.has_state && d.transport === 'bluetooth' && d.full_mode === false) {
      list.push({ id: 'simplebt', kind: 'info', title: 'Bluetooth: простой режим', text: 'Геймпад работает в базовом режиме: тачпад, свайпы и заряд батареи могут быть недоступны.' });
    }
    const uipi = reasonForUipi();
    // In handoff/mismatch the system layer still works and is blocked by UIPI
    // too, so only paused/passive hide the explanation.
    const injectMuted = mode === 'paused' || mode === 'passive';
    if (uipi.active && !injectMuted) {
      list.push({ id: 'uipi', kind: 'warn', title: uipi.title, text: uipi.text });
    } else if (uipi.recent && !injectMuted) {
      list.push({ id: 'uipi-recent', kind: 'info', title: 'Ввод был временно заблокирован Windows', text: uipi.recentText });
    }
    return list;
  }

  function renderBanners() {
    const host = $('#banners'); if (!host) return;
    const list = bannerList();
    const sig = JSON.stringify(list);
    if (sig === state._bannerSig) return;
    state._bannerSig = sig;
    host.innerHTML = list.map(function (b) {
      const icon = ICON[b.kind] || ICON.info;
      const action = b.action === 'resume'
        ? '<div class="banner-actions"><button type="button" class="btn btn-soft btn-sm" data-banner-action="resume">Продолжить</button></div>'
        : (b.action === 'open-updates'
          ? '<div class="banner-actions"><button type="button" class="btn btn-soft btn-sm" data-banner-action="open-updates">Открыть обновления</button></div>'
          : '');
      return '<div class="banner banner-' + b.kind + (b.compact ? ' is-compact' : '') + '" data-banner="' + escAttr(b.id) + '" role="status">' + icon +
        '<div class="banner-body"><b>' + esc(b.title) + '</b><span class="banner-text">' + esc(b.text) + '</span></div>' + action + '</div>';
    }).join('');
  }

  /* ---------------------------------------------------------------------- *
   *  DOOM secret mode (display.doom)
   * ---------------------------------------------------------------------- */
  const DOOM_ICON = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M12 3.2c.9 2.3 3.9 4.1 4.4 7.6.4 2.9-1.4 5.6-4.4 5.6s-4.8-2.3-4.4-5.2c.2-1.5 1-2.6 1.9-3.4.2 1 .8 1.7 1.5 2.1.1-2.3.6-4.6 1-6.7Z"/><path d="M8.2 19.6c.9.9 2.2 1.3 3.8 1.3s2.9-.4 3.8-1.3"/></svg>';
  const DOOM_PHASE_LABELS = { idle: 'не активирован', ready: 'запускается', running: 'запущен', suspended: 'приостановлен', error: 'ошибка запуска' };

  function doomInfo() {
    const raw = (state.display && state.display.doom && typeof state.display.doom === 'object') ? state.display.doom : null;
    const r = raw || {};
    let phase = String(r.phase || '');
    if (['idle', 'ready', 'running', 'suspended', 'error'].indexOf(phase) < 0) {
      if (r.alive) phase = r.suspended ? 'suspended' : 'running';
      else if (r.last_error) phase = 'error';
      else phase = 'idle';
    }
    const saves = Array.isArray(r.saves)
      ? r.saves.filter(function (s) { return typeof s === 'string' && s.trim() !== ''; })
      : [];
    const remRaw = Number(r.ready_remaining_ms);
    const rem = isFinite(remRaw) ? Math.max(0, remRaw) : (phase === 'ready' ? 5000 : 0);
    return {
      phase: phase,
      alive: !!r.alive || phase === 'running' || phase === 'suspended',
      suspended: !!r.suspended || phase === 'suspended',
      saves: saves,
      ready_remaining_ms: rem,
      last_error: r.last_error ? String(r.last_error) : null,
    };
  }
  function doomStructuralSig(d) {
    const raw = d && d.doom && typeof d.doom === 'object' ? d.doom : null;
    if (!raw) return null;
    const saves = Array.isArray(raw.saves) ? raw.saves : [];
    return [raw.phase, !!raw.alive, !!raw.suspended, saves, raw.last_error || null];
  }
  function doomCountdownSec() { return Math.max(0, Math.ceil(doomInfo().ready_remaining_ms / 1000)); }
  function doomSavesChips(saves) {
    return saves.map(function (s) { return '<code class="doom-save">' + esc(s) + '</code>'; }).join(' ');
  }
  function doomBtn(act, label, cls, small) {
    const busy = state.doomBusy;
    const isLaunchAct = act === 'continue' || act === 'new' || act === 'launch' || act === 'retry';
    let text = label;
    if (busy === 'launch' && isLaunchAct) text = 'Запускаем…';
    else if (busy === 'close' && act === 'close') text = 'Закрываем…';
    return '<button type="button" class="btn ' + (cls || 'btn-soft') + (small ? ' btn-sm' : '') + '" data-doom-action="' + act + '"' + (busy ? ' disabled' : '') + '>' + text + '</button>';
  }
  function doomLaunchButtonsHtml(info, small, emptyLabel) {
    if (info.saves.length) {
      return doomBtn('continue', 'Продолжить с сохранения', 'btn-doom', small) + doomBtn('new', 'Новая игра', 'btn-soft', small);
    }
    return doomBtn('launch', emptyLabel || 'Запустить новую игру', 'btn-doom', small);
  }

  function doomBannerHtml() {
    const info = doomInfo();
    const phase = info.phase;
    if (phase === 'idle') return '';
    const actErr = state.doomActionError ? '<div class="doom-error" role="alert">' + esc(state.doomActionError) + '</div>' : '';
    if (phase === 'ready') {
      const sec = doomCountdownSec();
      const savesLine = info.saves.length
        ? '<div class="doom-saves-line">Найдено сохранение: ' + doomSavesChips(info.saves.slice(0, 1)) + (info.saves.length > 1 ? ' <span class="muted">и ещё ' + (info.saves.length - 1) + '</span>' : '') + ' — DOOM продолжит с последнего.</div>'
        : '<div class="doom-saves-line muted">Сохранений нет — начнётся новая игра.</div>';
      return '<div class="doom-banner is-ready" role="status">' +
        '<span class="doom-emblem" aria-hidden="true">' + DOOM_ICON + '</span>' +
        '<div class="doom-main">' +
          '<div class="doom-title">DOOM запускается…</div>' +
          '<div class="doom-text">Звучит ретро-заставка и 8-битная тема DOOM — окно игры откроется автоматически через <b class="doom-count' + (sec <= 2 ? ' is-urgent' : '') + '" data-doom-countdown>' + esc(sec + ' с') + '</b>.</div>' +
          savesLine + actErr +
          '<div class="doom-progress" aria-hidden="true"><span data-doom-progress></span></div>' +
        '</div>' +
        '<div class="doom-actions">' + doomLaunchButtonsHtml(info, true) + '</div>' +
      '</div>';
    }
    if (phase === 'running' || phase === 'suspended') {
      const title = info.suspended
        ? 'DOOM свёрнут — отрисовка приостановлена'
        : 'DOOM запущен: геймпад и мышь управляют игрой';
      const savesLine = info.saves.length
        ? '<div class="doom-saves-line">Сохранения: <b>' + info.saves.length + '</b> ' + doomSavesChips(info.saves.slice(0, 3)) + (info.saves.length > 3 ? ' <span class="muted">…</span>' : '') + '</div>'
        : '';
      return '<div class="doom-banner is-running' + (info.suspended ? ' is-suspended' : '') + '" role="status">' +
        '<span class="doom-emblem" aria-hidden="true">' + DOOM_ICON + '</span>' +
        '<div class="doom-main">' +
          '<div class="doom-title">' + esc(title) + '</div>' +
          '<div class="doom-text">Левый стик / D-pad — идти и выбирать; × — принять и огонь; ○ — отмена или меню (Esc); □ — использовать; R2 — огонь; мышь — обзор и ЛКМ/ПКМ. Полная раскладка настраивается в «Настройки → Системные» (карточка DOOM).' + (info.suspended ? ' Разверните окно DOOM, чтобы продолжить игру.' : '') + '</div>' +
          savesLine + actErr +
        '</div>' +
        '<div class="doom-actions">' + doomBtn('close', 'Закрыть DOOM', 'btn-danger-soft', true) + '</div>' +
      '</div>';
    }
    const errText = info.last_error || 'Неизвестная ошибка запуска. Попробуйте ещё раз.';
    return '<div class="doom-banner is-error" role="alert">' +
      '<span class="doom-emblem" aria-hidden="true">' + ICON.warn + '</span>' +
      '<div class="doom-main">' +
        '<div class="doom-title">Не удалось запустить DOOM</div>' +
        '<div class="doom-text">' + esc(errText) + ' <span class="muted">Сохранения не удалены.</span></div>' +
        actErr +
      '</div>' +
      '<div class="doom-actions">' + doomBtn('retry', 'Повторить', 'btn-doom', true) + (info.saves.length ? doomBtn('new', 'Новая игра', 'btn-soft', true) : '') + '</div>' +
    '</div>';
  }

  function renderDoomBanner() {
    const host = $('#doom-banner'); if (!host) return;
    const info = doomInfo();
    const sig = JSON.stringify([info.phase, info.alive, info.suspended, info.saves, info.last_error, state.doomBusy, state.doomActionError]);
    if (sig !== state._doomSig) {
      state._doomSig = sig;
      const html = doomBannerHtml();
      host.innerHTML = html;
      host.hidden = !html;
    }
    if (info.phase === 'ready' && !host.hidden) updateDoomCountdown();
    syncRetroSplash(info);
  }

  // ---- Original retro boot splash (shown while phase === 'ready') --------
  // An original "32-bit console boot" animation: a faceted prism assembles,
  // the DUALSENSE MOUSE wordmark appears and a rail fills before DOOM opens.
  // It does not copy any console BIOS logo, wordmark or sound.
  function syncRetroSplash(info) {
    const el = $('#retro-splash'); if (!el) return;
    const phase = info && info.phase;
    if (phase === 'ready') {
      if (state._splashLastPhase !== 'ready') {
        state._splashLastPhase = 'ready';
        if (state._splashSkipped) return;
        state._splashActive = true;
        clearTimeout(state._splashTimer);
        el.hidden = false;
        el.classList.remove('is-leaving', 'is-play');
        // Restart CSS animations.
        void el.offsetWidth;
        el.classList.add('is-play');
        const rem = Math.max(600, Number(info.ready_remaining_ms) || 2700);
        state._splashTimer = setTimeout(function () {
          // Fallback: if the phase-change frame never arrives, fade out.
          if (state._splashActive) {
            state._splashActive = false;
            el.classList.remove('is-play');
            el.classList.add('is-leaving');
            setTimeout(function () { if (!state._splashActive) { el.hidden = true; el.classList.remove('is-leaving'); } }, 240);
          }
        }, rem + 250);
      }
    } else {
      state._splashSkipped = false;
      if (state._splashLastPhase === 'ready' || state._splashActive) hideRetroSplash();
      state._splashLastPhase = phase || 'idle';
    }
  }
  function hideRetroSplash() {
    state._splashActive = false;
    clearTimeout(state._splashTimer); state._splashTimer = null;
    const el = $('#retro-splash'); if (!el) return;
    el.classList.remove('is-play');
    el.classList.add('is-leaving');
    setTimeout(function () {
      if (!state._splashActive) {
        el.hidden = true;
        el.classList.remove('is-leaving');
      }
    }, 240);
  }

  function updateDoomCountdown() {
    const info = doomInfo();
    const ready = info.phase === 'ready';
    const sec = Math.max(0, Math.ceil(info.ready_remaining_ms / 1000));
    const urgent = ready && sec <= 2;
    const counts = $$('[data-doom-countdown]');
    if (counts.length) {
      const text = (ready ? sec : 0) + ' с';
      counts.forEach(function (el) {
        setText(el, text);
        if (el.classList.contains('is-urgent') !== urgent) el.classList.toggle('is-urgent', urgent);
      });
    }
    const bars = $$('[data-doom-progress]');
    if (bars.length) {
      const pct = (ready ? clamp(info.ready_remaining_ms / 2700 * 100, 0, 100) : 0).toFixed(1) + '%';
      bars.forEach(function (el) {
        if (el.dataset.w !== pct) { el.dataset.w = pct; el.style.setProperty('--doom-left', pct); }
      });
    }
  }

  async function refreshAfterDoomAction() {
    renderDoomBanner();
    if (state.screen === 'system') updateSystemDynamicDom();
    try { await loadBootstrap({ refresh: true }); } catch (err) { if (err.unauthorized) return; }
    startLiveLoop();
  }

  async function doomLaunch(cont) {
    if (state.doomBusy || state.sessionExpired) return;
    state.doomBusy = 'launch';
    state.doomActionError = '';
    renderDoomBanner();
    if (state.screen === 'system') updateSystemDynamicDom();
    try {
      await api('/api/doom/launch', { method: 'POST', body: { continue: !!cont } });
      state.doomBusy = '';
      makeToast(cont ? 'DOOM запускается: продолжаем с сохранения' : 'DOOM запускается: новая игра', 'info', 2800);
      await refreshAfterDoomAction();
    } catch (err) {
      state.doomBusy = '';
      if (err.unauthorized) return;
      state.doomActionError = err.message || 'Не удалось запустить DOOM';
      makeToast('Не удалось запустить DOOM: ' + state.doomActionError, 'error', 7000);
    }
    renderDoomBanner();
    if (state.screen === 'system') updateSystemDynamicDom();
  }

  async function doomClose() {
    if (state.doomBusy || state.sessionExpired) return;
    state.doomBusy = 'close';
    state.doomActionError = '';
    renderDoomBanner();
    if (state.screen === 'system') updateSystemDynamicDom();
    try {
      await api('/api/doom/close', { method: 'POST' });
      state.doomBusy = '';
      makeToast('Закрываем DOOM… Сохранения остаются', 'info', 2800);
      await refreshAfterDoomAction();
    } catch (err) {
      state.doomBusy = '';
      if (err.unauthorized) return;
      state.doomActionError = err.message || 'Не удалось закрыть DOOM';
      makeToast('Не удалось закрыть DOOM: ' + state.doomActionError, 'error', 7000);
    }
    renderDoomBanner();
    if (state.screen === 'system') updateSystemDynamicDom();
  }

  function onDoomClick(e) {
    const btn = e.target && e.target.closest ? e.target.closest('[data-doom-action]') : null;
    if (!btn || btn.disabled) return;
    const act = btn.dataset.doomAction;
    if (act === 'continue') doomLaunch(true);
    else if (act === 'new' || act === 'launch') doomLaunch(false);
    else if (act === 'retry') doomLaunch(doomInfo().saves.length > 0);
    else if (act === 'close') doomClose();
  }

  function systemDoomBodyHtml() {
    const info = doomInfo();
    const phase = info.phase;
    const saves = info.saves;
    const actErr = state.doomActionError ? '<div class="doom-error" role="alert">' + esc(state.doomActionError) + '</div>' : '';
    const pill = '<span class="doom-pill" data-phase="' + escAttr(phase) + '"><span class="doom-pill-dot" aria-hidden="true"></span>' + esc(DOOM_PHASE_LABELS[phase] || phase) + '</span>';
    let main = '';
    let actions = '';
    if (phase === 'idle') {
      main = '<div class="doom-status-line">' + pill + '</div>' +
        '<p class="doom-text">' + (saves.length
          ? 'DOOM сейчас не запущен. Можно продолжить с сохранения или начать новую игру.'
          : 'DOOM сейчас не запущен. Нажмите «Запустить DOOM», чтобы начать новую игру.') + '</p>' +
        actErr;
      actions = doomLaunchButtonsHtml(info, false, 'Запустить DOOM');
    } else if (phase === 'ready') {
      const sec = doomCountdownSec();
      main = '<div class="doom-status-line">' + pill +
          '<span class="doom-text-inline">DOOM откроется автоматически через <b class="doom-count' + (sec <= 2 ? ' is-urgent' : '') + '" data-doom-countdown>' + esc(sec + ' с') + '</b>' + (saves.length ? ' (продолжит с последнего сохранения).' : ' (новая игра).') + '</span></div>' +
        '<div class="doom-progress" aria-hidden="true"><span data-doom-progress></span></div>' + actErr;
      actions = doomLaunchButtonsHtml(info, false, 'Запустить новую игру');
    } else if (phase === 'running' || phase === 'suspended') {
      main = '<div class="doom-status-line">' + pill +
          '<span class="doom-text-inline">' + esc(info.suspended ? 'DOOM свёрнут — отрисовка приостановлена.' : 'DOOM запущен; геймпад и мышь работают напрямую.') + '</span></div>' +
        '<p class="doom-text">' + (info.suspended
          ? 'Разверните окно DOOM, чтобы продолжить игру: геймпад и мышь снова заработают сразу. Сохранения и настройки управления остаются на месте.'
          : 'Играйте с геймпада или мыши: геймпад передаёт нажатия в DOOM напрямую и работает, даже если окно игры не в фокусе. Раскладка и чувствительность мыши настраиваются ниже. <b>Alt+Enter</b> или <b>F11</b> — во весь экран.') + '</p>' + actErr;
      actions = doomBtn('close', 'Закрыть DOOM', 'btn-danger-soft', false);
    } else {
      main = '<div class="doom-status-line">' + pill + '<span class="doom-text-inline">Не удалось запустить DOOM.</span></div>' +
        '<div class="field-error" role="alert">' + esc(info.last_error || 'Неизвестная ошибка запуска.') + '</div>' + actErr;
      actions = doomBtn('retry', 'Повторить', 'btn-doom', false) + (saves.length ? doomBtn('new', 'Новая игра', 'btn-soft', false) : '') + (info.alive ? doomBtn('close', 'Закрыть DOOM', 'btn-danger-soft', false) : '');
    }
    const savesBlock = saves.length
      ? '<div class="doom-saves"><span class="doom-saves-label">Сохранения (' + saves.length + '):</span>' + doomSavesChips(saves) + '</div>'
      : '<div class="doom-saves is-empty"><span class="doom-saves-label">Сохранения:</span><span class="muted">пока нет — первый запуск начнёт новую игру</span></div>';
    return '<div class="doom-sys">' +
      '<div class="doom-sys-main">' + main + '</div>' +
      '<div class="doom-sys-side">' + savesBlock +
        '<div class="doom-actions">' + actions + '</div>' +
        '<p class="hint">Пока DOOM запущен, профильные бинды, курсор и системные шорткаты DualSense Mouse отключены; геймпад и мышь управляют только DOOM. Сохранения лежат в <code class="inline-code">%APPDATA%\\DualSenseMouse\\doom\\saves</code> и при закрытии игры не удаляются.</p>' +
      '</div>' +
    '</div>';
  }

  /* ---- DOOM control & mouse settings (config.doom) ---- */
  function doomLayoutName(name) { return name === 'custom' ? 'custom' : 'classic'; }
  function doomCfg() {
    const raw = (state.config && state.config.doom && typeof state.config.doom === 'object') ? state.config.doom : {};
    const d = Object.assign({
      layout: 'classic', mouse_enabled: true, mouse_sensitivity: 1.0, mouse_invert_y: false,
      discovered: false, bindings: Object.assign({}, DOOM_CLASSIC),
    }, raw);
    // Old saved presets ("classic"/"modern") both map to the new RC8 standard.
    d.layout = doomLayoutName(d.layout);
    if (d.layout === 'classic') d.bindings = Object.assign({}, DOOM_CLASSIC);
    return d;
  }
  function doomMut() {
    if (!state.config.doom || typeof state.config.doom !== 'object') {
      state.config.doom = { layout: 'classic', mouse_enabled: true, mouse_sensitivity: 1.0, mouse_invert_y: false, discovered: false, bindings: Object.assign({}, DOOM_CLASSIC) };
    }
    const d = state.config.doom;
    d.layout = doomLayoutName(d.layout);
    if (!d.bindings || typeof d.bindings !== 'object') d.bindings = Object.assign({}, DOOM_CLASSIC);
    if (d.layout === 'classic') d.bindings = Object.assign({}, DOOM_CLASSIC);
    return d;
  }
  function doomLayoutBindings(_name) { return Object.assign({}, DOOM_CLASSIC); }
  function doomBindingsFor(d) {
    if (d.layout === 'custom') return Object.assign({}, DOOM_CLASSIC, d.bindings || {});
    return Object.assign({}, DOOM_CLASSIC);
  }
  function doomDiscovered() {
    const d = state.config && state.config.doom;
    const info = doomInfo();
    return !!(d && d.discovered) || info.phase !== 'idle';
  }
  function systemDoomControlsHtml() {
    const d = doomCfg();
    const bind = doomBindingsFor(d);
    const layout = d.layout === 'custom' ? 'custom' : 'classic';
    const layoutSeg = DOOM_LAYOUTS.map(function (l) {
      const on = layout === l[0];
      return '<button type="button" class="seg-btn' + (on ? ' is-active' : '') + '" data-doom-layout="' + l[0] + '" aria-pressed="' + (on ? 'true' : 'false') + '">' + l[1] + '</button>';
    }).join('') + (layout === 'custom' ? '<span class="doom-custom-badge" title="Раскладка изменена вручную">Своя</span>' : '');
    let rows = '';
    let lastGroup = '';
    DOOM_CONTROLS.forEach(function (c) {
      if (c[2] !== lastGroup) {
        lastGroup = c[2];
        rows += '<div class="doom-bind-group">' + esc(lastGroup) + '</div>';
      }
      const val = bind[c[0]] || 'none';
      const opts = DOOM_ACTIONS.map(function (a) {
        return '<option value="' + a[0] + '"' + (a[0] === val ? ' selected' : '') + '>' + esc(a[1]) + '</option>';
      }).join('');
      rows += '<label class="doom-bind-row"><span class="doom-bind-name">' + esc(c[1]) + '</span>' +
        '<select class="select select-sm" data-doom-bind="' + escAttr(c[0]) + '" aria-label="' + escAttr('Действие в DOOM для ' + c[1]) + '">' + opts + '</select></label>';
    });
    const sens = clamp(num(d.mouse_sensitivity, 1.0), 0.25, 3.0);
    const mouseOff = d.mouse_enabled === false;
    return '<div class="doom-controls">' +
      '<div class="doom-ctl-intro"><h3 class="doom-ctl-title">Управление геймпадом и мышью</h3>' +
        '<p class="card-desc">Настройте, что делают кнопки и стики в DOOM, и как работает мышь. Геймпад передаёт нажатия в игру напрямую и работает, даже если окно DOOM не в фокусе. Мышь обрабатывается самим DOOM: <b>ЛКМ</b> — огонь, <b>ПКМ</b> — использовать, <b>колесо</b> — сменить оружие.</p></div>' +
      '<div class="doom-ctl-grid">' +
        '<div class="doom-ctl-col">' +
          '<div class="doom-ctl-block"><span class="doom-ctl-label">Раскладка геймпада</span>' +
            '<div class="doom-layout-row"><div class="seg" role="group" aria-label="Раскладка геймпада">' + layoutSeg + '</div>' +
              '<button type="button" class="btn btn-ghost btn-sm" data-doom-reset-layout>Сбросить к пресету</button></div>' +
            '<p class="hint"><b>Стандарт:</b> левый стик и D-pad — вперёд/назад и стрейф, правый стик — поворот, □ — огонь, × — прыжок, L1/R1 — предыдущее/следующее оружие, L2 — использовать, R2 — огонь, L3 — бег. Любая правка в списке ниже переводит раскладку в «Свою».</p></div>' +
          '<div class="doom-ctl-block"><span class="doom-ctl-label">Мышь в DOOM</span>' +
            '<label class="switch-row"><span class="switch switch-sm"><input type="checkbox" data-doom-toggle="mouse_enabled"' + (!mouseOff ? ' checked' : '') + '><span class="switch-track"></span></span>' +
              '<span class="switch-copy"><b>Мышь работает в DOOM</b><small>В уровне курсор скрыт и удерживается в окне: мышь поворачивает, ЛКМ стреляет, ПКМ открывает двери и нажимает переключатели. В меню курсор свободен.</small></span></label>' +
            '<div class="ov-row"><label class="ov-label" for="doom-mouse-sens">Чувствительность</label>' +
              '<input type="range" id="doom-mouse-sens" min="0.25" max="3" step="0.05" value="' + sens.toFixed(2) + '" data-doom-range="mouse_sensitivity"' + (mouseOff ? ' disabled' : '') + '>' +
              '<output class="ov-val" data-doom-out="mouse_sensitivity">' + sens.toFixed(2) + '×</output></div>' +
            '<label class="switch-row"><span class="switch switch-sm"><input type="checkbox" data-doom-toggle="mouse_invert_y"' + (d.mouse_invert_y ? ' checked' : '') + (mouseOff ? ' disabled' : '') + '><span class="switch-track"></span></span>' +
              '<span class="switch-copy"><b>Инвертировать обзор по Y</b><small>Движение мыши вверх — назад, вниз — вперёд.</small></span></label>' +
            '<p class="hint">Применяется сразу, в том числе во время игры. Чувствительность 1,00× — стандартная чувствительность DOOM (5).</p></div>' +
        '</div>' +
        '<div class="doom-ctl-col"><div class="doom-ctl-block"><span class="doom-ctl-label">Кнопка геймпада → действие в DOOM</span>' +
          '<div class="doom-bind-grid">' + rows + '</div>' +
          '<p class="hint">У каждой кнопки одно действие; ненужные переведите в «Ничего». «Закрыть DOOM» срабатывает при удержании 1 секунду. Настройки применяются на лету и сохраняются автоматически.</p></div></div>' +
      '</div>' +
    '</div>';
  }
  function refreshDoomControlsDom() {
    const dc = $('#sys-doom-controls'); if (!dc) return;
    dc.dataset.sig = JSON.stringify(doomCfg());
    dc.innerHTML = systemDoomControlsHtml();
    syncRanges(dc);
  }

  /* ---- Optional extensions (generic add-on loader; core has none built in) ---- */
  function extStatusLabel(e) {
    switch (e && e.status) {
      case 'disabled': return 'выключено';
      case 'starting': return 'запускается…';
      case 'running': return 'запущено';
      case 'active': return 'активно';
      case 'error': return 'ошибка запуска';
      case 'invalid': return 'некорректное расширение';
      case 'unlicensed': return 'нужен токен';
      default: return String((e && e.status) || 'неизвестно');
    }
  }
  function systemExtensionsHtml() {
    const list = Array.isArray(state.extensions) ? state.extensions : [];
    if (!list.length) {
      return '<div class="ext-empty">Расширения не установлены. Чтобы добавить, поместите папку расширения (например, <code>swipe-keypad</code>) в <code>extensions</code> рядом с программой или в <code>%LOCALAPPDATA%\\DualSenseMouse\\extensions</code>. Без расширений основная программа работает как обычно.</div>';
    }
    return '<div class="ext-list">' + list.map(function (e) {
      const id = String(e.id || '');
      const busy = state.extBusyId === id;
      const needLicense = !!(e.valid && e.license_required && !e.licensed);
      const premium = e.premium ? '<span class="ext-badge ext-badge-premium">Премиум-расширение</span>' : '';
      const tokenOk = e.premium && e.valid && e.licensed ? '<span class="ext-badge ext-badge-ok">Токен принят</span>' : '';
      const bad = !e.valid ? '<span class="ext-badge ext-badge-error">Ошибка</span>' : '';
      const status = '<span class="ext-status" data-status="' + escAttr(String(e.status || '')) + '">' + esc(extStatusLabel(e)) + '</span>';
      const head = '<div class="ext-head"><div class="ext-name-row"><b>' + esc(e.name || id) + '</b>' +
        (e.version ? '<span class="ext-ver">v' + esc(e.version) + '</span>' : '') + premium + tokenOk + bad + status + '</div>' +
        (e.description ? '<p class="ext-desc">' + esc(e.description) + '</p>' : '') +
        (e.error ? '<div class="field-error" role="alert">' + esc(e.error) + '</div>' : '') + '</div>';
      let licenseBox = '';
      if (needLicense) {
        const draft = (state.extLicenseDraft && state.extLicenseDraft[id]) || {};
        const lBusy = state.extLicenseBusy === id;
        const ready = !!(draft.tokenText && draft.sigText);
        licenseBox = '<div class="ext-license-box" data-ext-license-box="' + escAttr(id) + '">' +
          '<div class="ext-license-title">Лицензионный токен</div>' +
          '<p class="ext-license-hint">Платное расширение запускается только после проверки токена основной программой: подпись RSA-3072 PSS, привязка к устройству и версии, ограниченное окно ротации. Само расширение токен не получает и не проверяет.</p>' +
          '<div class="ext-license-files">' +
            '<label class="ext-license-file"><span>Токен <code>.json</code></span><input type="file" accept=".json,application/json" data-ext-token-file="' + escAttr(id) + '"></label>' +
            '<label class="ext-license-file"><span>Подпись <code>.sig</code></span><input type="file" accept=".sig,.txt" data-ext-sig-file="' + escAttr(id) + '"></label>' +
          '</div>' +
          '<div class="ext-license-picked"><span' + (draft.tokenName ? ' class="is-picked"' : '') + '>' + (draft.tokenName ? 'Токен: ' + esc(draft.tokenName) : 'Токен не выбран') + '</span>' +
            '<span' + (draft.sigName ? ' class="is-picked"' : '') + '>' + (draft.sigName ? 'Подпись: ' + esc(draft.sigName) : 'Подпись не выбрана') + '</span></div>' +
          (draft.error ? '<div class="field-error" role="alert">' + esc(draft.error) + '</div>' : '') +
          '<button type="button" class="btn btn-primary btn-sm ext-license-btn" data-ext-license-install="' + escAttr(id) + '"' + (lBusy || !ready ? ' disabled' : '') + '>' + (lBusy ? 'Проверка…' : 'Установить токен') + '</button>' +
          '</div>';
      }
      let toggle = '';
      if (e.valid && needLicense) {
        toggle = '<label class="switch-row ext-toggle is-locked"><span class="switch"><input type="checkbox" disabled><span class="switch-track"></span></span>' +
          '<span class="switch-copy"><b>Нужен лицензионный токен</b>' +
          '<small>После установки действующего токена расширение можно будет включить; основная программа работает и без него.</small></span></label>';
      } else if (e.valid) {
        toggle = '<label class="switch-row ext-toggle"><span class="switch"><input type="checkbox" data-ext-toggle="' + escAttr(id) + '"' +
          (e.enabled ? ' checked' : '') + (busy ? ' disabled' : '') + '><span class="switch-track"></span></span>' +
          '<span class="switch-copy"><b>' + (e.enabled ? 'Расширение включено' : 'Включить расширение') + '</b>' +
          '<small>' + (e.enabled ? 'Сервис запускает его отдельным процессом; при удалении папки или остановке ввод вернётся к основной программе.' : 'Необязательное дополнение: включается на лету; основная программа работает и без него.') + '</small></span></label>';
      }
      return '<div class="ext-item' + (e.enabled && e.valid && !needLicense ? ' is-on' : '') + (e.valid ? '' : ' is-error') + (needLicense ? ' is-locked' : '') + '">' + head + licenseBox + toggle + '</div>';
    }).join('') + '</div>';
  }
  function refreshExtensionsDom(force) {
    const host = $('#sys-ext-body'); if (!host) return;
    // Background refreshes must not detach an open file picker: the change
    // event would never reach the removed input. Explicit force-refreshes
    // (after a file was read or a token was installed) still redraw.
    const activeEl = document.activeElement;
    if (!force && activeEl && host.contains(activeEl) && activeEl.matches && activeEl.matches('input[type="file"]')) return;
    const drafts = {};
    Object.keys(state.extLicenseDraft || {}).forEach(function (k) {
      const d = state.extLicenseDraft[k] || {};
      drafts[k] = { tokenName: d.tokenName || '', sigName: d.sigName || '', error: d.error || '', ready: !!(d.tokenText && d.sigText) };
    });
    const sig = JSON.stringify([state.extensions, state.extBusyId, state.extLicenseBusy, drafts]);
    if (!force && host.dataset.sig === sig) return;
    host.dataset.sig = sig;
    host.innerHTML = systemExtensionsHtml();
    refreshSttDom();
    refreshSwipeDom();
  }
  function extLicenseDraft(id) {
    state.extLicenseDraft = state.extLicenseDraft || {};
    if (!state.extLicenseDraft[id]) state.extLicenseDraft[id] = {};
    return state.extLicenseDraft[id];
  }
  async function readExtTokenFile(id, file) {
    if (!id || !file) return;
    const d = extLicenseDraft(id);
    d.error = '';
    try {
      const text = await file.text();
      if (!text.trim()) throw new Error('файл пуст');
      if (text.length > 64 * 1024) throw new Error('файл больше 64 КБ');
      d.tokenText = text;
      d.tokenName = file.name || 'token.json';
    } catch (err) {
      d.tokenText = ''; d.tokenName = '';
      d.error = 'Не удалось прочитать токен: ' + (err && err.message ? err.message : 'ошибка');
    }
    refreshExtensionsDom(true);
  }
  async function readExtSigFile(id, file) {
    if (!id || !file) return;
    const d = extLicenseDraft(id);
    d.error = '';
    try {
      const buf = await file.arrayBuffer();
      const u8 = new Uint8Array(buf);
      let text = '';
      if (u8.length >= 4 && u8[0] === 0x44 && u8[1] === 0x53 && u8[2] === 0x4D && u8[3] === 0x2D) {
        text = new TextDecoder('utf-8').decode(u8).trim();
      } else {
        // A .sig may be binary (384 bytes) or a text hex file (as written by
        // legacy tooling). A hex text file must be sent as-is, not hex-encoded
        // a second time; binary bytes are converted to hex.
        let utf8 = '';
        try { utf8 = new TextDecoder('utf-8', { fatal: true }).decode(u8).trim(); } catch (_) { utf8 = ''; }
        const compactHex = utf8.replace(/\s+/g, '');
        if (utf8 && /^[0-9a-fA-F\s]+$/.test(utf8) && compactHex.length >= 64 && compactHex.length % 2 === 0) {
          text = utf8;
        } else {
          if (!u8.length || u8.length > 16 * 1024) throw new Error('подпись пуста или больше 16 КБ');
          for (let i = 0; i < u8.length; i++) text += (u8[i] < 16 ? '0' : '') + u8[i].toString(16);
        }
      }
      if (!text) throw new Error('подпись пуста');
      d.sigText = text;
      d.sigName = file.name || 'token.sig';
    } catch (err) {
      d.sigText = ''; d.sigName = '';
      d.error = 'Не удалось прочитать подпись: ' + (err && err.message ? err.message : 'ошибка');
    }
    refreshExtensionsDom(true);
  }
  async function installExtensionLicense(id) {
    if (state.extLicenseBusy || state.sessionExpired) return;
    const d = (state.extLicenseDraft || {})[id] || {};
    if (!d.tokenText || !d.sigText) { makeToast('Выберите файл токена и файл подписи', 'error', 4000); return; }
    state.extLicenseBusy = id;
    refreshExtensionsDom(true);
    try {
      const resp = await api('/api/extensions/license', { method: 'POST', body: { id: id, token: d.tokenText, signature: d.sigText } });
      if (Array.isArray(resp.extensions)) state.extensions = resp.extensions;
      if (state.extLicenseDraft) delete state.extLicenseDraft[id];
      makeToast('Лицензионный токен принят основной программой', 'success', 3200);
    } catch (err) {
      d.error = err && err.message ? err.message : 'Токен отклонён';
      if (!err.unauthorized) makeToast('Токен не принят: ' + d.error, 'error', 7000);
    }
    state.extLicenseBusy = '';
    refreshExtensionsDom(true);
  }
  async function toggleExtension(id, enabled) {
    if (state.extBusyId || state.sessionExpired) return;
    state.extBusyId = id;
    refreshExtensionsDom(true);
    try {
      const resp = await api('/api/extensions/toggle', { method: 'POST', body: { id: id, enabled: !!enabled } });
      if (Array.isArray(resp.extensions)) state.extensions = resp.extensions;
      makeToast(enabled ? 'Расширение включено' : 'Расширение выключено', 'success', 2600);
    } catch (err) {
      if (!err.unauthorized) makeToast('Не удалось переключить расширение: ' + err.message, 'error', 6500);
      try { await loadBootstrap({ refresh: true }); } catch (_) { /* keep current */ }
    }
    state.extBusyId = '';
    refreshExtensionsDom(true);
  }

  /* ---- Voice operator (STT 0.2.4) settings card ---- */
  function sttCfgData() {
    return Object.assign({
      language: 'auto', voice_mode: 'auto', wake_word: 'jarvis', wake_word_required: false, dry_run: false,
      shell_enabled: false, mute_button: true, volume_step: 10,
      custom_commands_count: 0, app_aliases_count: 0,
    }, state.sttCfg || {});
  }
  function sttCardHtml() {
    const cfg = sttCfgData();
    const busy = !!state.sttBusy;
    const dis = busy ? ' disabled' : '';
    if (state.sttLoading && !state.sttCfg) return '<div class="ext-empty">Загрузка настроек голосового оператора…</div>';
    const ext = (Array.isArray(state.extensions) ? state.extensions : []).find(function (e) { return e && e.id === 'stt'; });
    const seg = function (attr, cur, items) {
      return '<div class="seg seg-sm stt-seg" role="group">' + items.map(function (it) {
        const on = cur === it[0];
        return '<button type="button" class="seg-btn' + (on ? ' is-active' : '') + '" data-' + attr + '="' + it[0] + '" aria-pressed="' + (on ? 'true' : 'false') + '"' + dis + '>' + esc(it[1]) + '</button>';
      }).join('') + '</div>';
    };
    const sw = function (key, title, desc) {
      return '<label class="switch-row"><span class="switch"><input type="checkbox" data-stt-toggle="' + key + '"' + (cfg[key] ? ' checked' : '') + dis + '><span class="switch-track"></span></span>' +
        '<span class="switch-copy"><b>' + title + '</b><small>' + desc + '</small></span></label>';
    };
    let status = '';
    if (!ext) {
      status = '<div class="callout callout-muted">' + ICON.info + '<div>Расширение STT не установлено: настройки сохранятся в <code class="inline-code">stt/config.json</code> и применятся после его установки.</div></div>';
    } else if (!ext.enabled) {
      status = '<div class="callout callout-muted">' + ICON.info + '<div>Расширение «Голосовой ввод» выключено. Включите его выше, чтобы Jarvis слушал микрофон; настройки уже можно подготовить.</div></div>';
    } else if (ext.error) {
      status = '<div class="field-error" role="alert">' + esc(ext.error) + '</div>';
    }
    if (cfg.config_warning) status += '<div class="callout callout-warn" role="status">' + ICON.warn + '<div>' + esc(String(cfg.config_warning)) + '</div></div>';
    if (state.sttError) status += '<div class="field-error" role="alert">' + esc(state.sttError) + '</div>';
    if (state.sttShellConfirm) {
      status += '<div class="callout callout-warn" role="alertdialog" aria-label="Подтверждение shell-команд">' + ICON.warn +
        '<div><b>Разрешить PowerShell/cmd команды?</b> Будут выполняться только явно описанные вами фразы из <code class="inline-code">custom_commands</code> и только после голосового подтверждения «Jarvis, подтверди». ' +
        '<div class="banner-actions" style="margin-top:8px"><button type="button" class="btn btn-danger-soft btn-sm" data-stt-shell-confirm="1"' + dis + '>Разрешить</button>' +
        '<button type="button" class="btn btn-soft btn-sm" data-stt-shell-cancel="1"' + dis + '>Отмена</button></div></div></div>';
    }
    return status +
      '<div class="stt-grid">' +
        '<div class="stt-block"><span class="stt-block-title">Режим</span>' +
          seg('stt-mode', cfg.voice_mode, [['auto', 'Авто'], ['dictation', 'Диктовка'], ['commands', 'Команды']]) +
          '<p class="hint"><b>Авто</b> — команда выполняется сразу (можно и с «Jarvis, …»), обычная речь — текст. <b>Диктовка</b> — только текст. <b>Команды</b> — только команды.</p></div>' +
        '<div class="stt-block"><span class="stt-block-title">Язык распознавания и команд</span>' +
          seg('stt-lang', cfg.language, [['auto', 'AUTO'], ['ru', 'РУС'], ['en', 'ENG']]) +
          '<p class="hint"><b>AUTO</b> берёт язык системы (сейчас поддерживаются русский и английский; для других стран — английский). Кодовое слово <b>Jarvis / Джарвис</b> принимается всегда, но по умолчанию не требуется.</p></div>' +
        '<div class="stt-block"><span class="stt-block-title">Режим записи</span>' +
          seg('stt-record', cfg.toggle ? 'toggle' : 'hold', [['hold', 'Удержание'], ['toggle', 'ВКЛ / ВЫКЛ']]) +
          '<p class="hint"><b>Удержание</b> — push-to-talk: отпустите кнопку после фразы; короткое нажатие не прервёт запись (мин. окно 1.5 с, авто-стоп по паузе или предел 12 с). <b>ВКЛ / ВЫКЛ</b> — первое нажатие включает запись, второе выключает и распознаёт: удобно для команд и длинной диктовки без авто-останова.</p></div>' +
        '<div class="stt-block"><span class="stt-block-title">Максимальная длина записи</span>' +
          seg('stt-max', String(Number(cfg.max_record_secs) || 60), [['30', '30 с'], ['60', '60 с'], ['120', '120 с'], ['300', '300 с']]) +
          '<p class="hint">Жёсткий предел одной записи (1–300 с, по умолчанию 60 с): по достижении микрофон закрывается. В режиме <b>ВКЛ / ВЫКЛ</b> для длинной диктовки выберите 120 или 300 с.</p></div>' +
      '</div>' +
      '<div class="stt-examples" aria-label="Примеры команд">' +
        '<span class="stt-example">«прибавь звук»</span>' +
        '<span class="stt-example">«открой Telegram»</span>' +
        '<span class="stt-example">«будильник на 7:30»</span>' +
        '<span class="stt-example">«Jarvis, сверни окно»</span>' +
      '</div>' +
      '<div class="toggle-list stt-toggles">' +
        sw('wake_word_required', 'Требовать кодовое слово «Jarvis»', 'По умолчанию выключено: команды выполняются без «Jarvis» (само слово тоже принимается). Включите для защиты от случайных срабатываний — тогда команда без кодового слова не выполняется.') +
        sw('mute_button', 'Mute запускает запись', 'Кнопка Mute геймпада запускает голосовой ввод: в режиме «Удержание» короткое нажатие — запись идёт минимум 1.5 с и останавливается после паузы (говорите сразу), удержание — push-to-talk; в режиме «ВКЛ / ВЫКЛ» первое нажатие включает запись, второе — выключает. В «Авто» и «Команды» запись разрешена и без текстового поля.') +
        sw('dry_run', 'Пробный режим (dry-run)', 'Команды только разбираются и показываются в оверлее — громкость, окна, приложения, будильники и shell-команды не выполняются.') +
        sw('shell_enabled', 'Разрешить PowerShell/cmd команды', 'Выполняются только явно описанные вами фразы из custom_commands в stt/config.json и только после голосового подтверждения «подтверди» (или «Jarvis, подтверди»).') +
      '</div>' +
      '<p class="hint">Адаптивный словарь: <code>app_aliases</code> («танки» → tanki.exe) и <code>custom_commands</code> (фраза → launch / powershell / cmd) в <code>stt/config.json</code>. Сейчас: команд — ' + esc(String(cfg.custom_commands_count || 0)) + ', псевдонимов — ' + esc(String(cfg.app_aliases_count || 0)) + '. Shell-команды никогда не собираются из распознанной речи.</p>';
  }
  function refreshSttDom(force) {
    const host = $('#sys-stt-body'); if (!host) return;
    const ext = (Array.isArray(state.extensions) ? state.extensions : []).find(function (e) { return e && e.id === 'stt'; });
    const sig = JSON.stringify([state.sttCfg, state.sttBusy, state.sttLoading, state.sttError, state.sttShellConfirm, ext ? [ext.enabled, ext.running, ext.error, ext.version] : null]);
    if (!force && host.dataset.sig === sig) return;
    host.dataset.sig = sig;
    host.innerHTML = sttCardHtml();
  }
  async function loadSttConfig(force) {
    if (state.sttLoading || state.sessionExpired) return;
    if (state.sttCfg && !force) return;
    if (!state.booted) return;
    state.sttLoading = true;
    refreshSttDom();
    try {
      const resp = await api('/api/stt/config');
      if (resp && resp.config) { state.sttCfg = resp.config; state.sttError = null; }
    } catch (err) {
      if (!err.unauthorized) state.sttError = 'Не удалось загрузить настройки STT: ' + (err.message || 'ошибка');
    }
    state.sttLoading = false;
    refreshSttDom(true);
  }
  async function saveSttPatch(patch) {
    if (state.sttBusy || state.sessionExpired) return;
    state.sttBusy = true;
    state.sttError = null;
    state.sttShellConfirm = false;
    refreshSttDom(true);
    try {
      const resp = await api('/api/stt/config', { method: 'PUT', body: patch });
      if (resp && resp.ok) {
        if (resp.config) state.sttCfg = resp.config;
        if (Array.isArray(resp.extensions)) { state.extensions = resp.extensions; refreshExtensionsDom(true); }
        makeToast(resp.restarted ? 'Настройки голосового оператора сохранены · STT перезапущен' : 'Настройки голосового оператора сохранены', 'success', 2800);
      } else {
        state.sttError = (resp && resp.error) ? resp.error : 'не удалось сохранить настройки';
        makeToast('Не удалось сохранить настройки STT: ' + state.sttError, 'error', 6500);
      }
    } catch (err) {
      if (!err.unauthorized) {
        state.sttError = err.message || 'нет связи с сервисом';
        makeToast('Не удалось сохранить настройки STT: ' + state.sttError, 'error', 6500);
      }
    }
    state.sttBusy = false;
    refreshSttDom(true);
  }

  /* ---- Swipe-KeyPad 0.3.1 settings card ---- */
  function swipeCfgData() {
    return Object.assign({ opacity: 65, language: 'auto', auto_cap: true, quick_replies: [] }, state.swipeCfg || {});
  }
  function swipeCardHtml() {
    const cfg = swipeCfgData();
    const busy = !!state.swipeBusy;
    const dis = busy ? ' disabled' : '';
    if (state.swipeLoading && !state.swipeCfg) return '<div class="ext-empty">Загрузка настроек Swipe-KeyPad…</div>';
    const ext = (Array.isArray(state.extensions) ? state.extensions : []).find(function (e) { return e && e.id === 'swipe-keypad'; });
    let status = '';
    if (!ext) {
      status = '<div class="callout callout-muted">' + ICON.info + '<div>Расширение Swipe-KeyPad не установлено: настройки сохранятся в <code class="inline-code">swipe/config.json</code> и применятся после его установки.</div></div>';
    } else if (!ext.enabled) {
      status = '<div class="callout callout-muted">' + ICON.info + '<div>Расширение Swipe-KeyPad выключено. Включите его выше, чтобы клавиатура геймпада заработала; настройки уже можно подготовить.</div></div>';
    } else if (ext.error) {
      status = '<div class="field-error" role="alert">' + esc(ext.error) + '</div>';
    }
    if (state.swipeError) status += '<div class="field-error" role="alert">' + esc(state.swipeError) + '</div>';
    const seg = function (attr, cur, items) {
      return '<div class="seg seg-sm stt-seg" role="group">' + items.map(function (it) {
        const on = cur === it[0];
        return '<button type="button" class="seg-btn' + (on ? ' is-active' : '') + '" data-' + attr + '="' + it[0] + '" aria-pressed="' + (on ? 'true' : 'false') + '"' + dis + '>' + esc(it[1]) + '</button>';
      }).join('') + '</div>';
    };
    const qr = Array.isArray(cfg.quick_replies) ? cfg.quick_replies.join(', ') : '';
    return status +
      '<div class="stt-grid swipe-grid">' +
        '<div class="stt-block"><span class="stt-block-title">Прозрачность оверлея: <b id="swipe-opacity-out">' + esc(String(cfg.opacity)) + '%</b></span>' +
          '<input type="range" min="10" max="100" step="1" value="' + escAttr(String(cfg.opacity)) + '" data-swipe-range="opacity" aria-label="Прозрачность оверлея"' + dis + '>' +
          '<p class="hint">10% — почти незаметный фон, 100% — полностью непрозрачный.</p></div>' +
        '<div class="stt-block"><span class="stt-block-title">Язык подсказок</span>' + seg('swipe-lang', cfg.language, [['auto', 'Авто'], ['ru', 'РУС'], ['en', 'ENG']]) +
          '<p class="hint"><b>Авто</b> следует языку интерфейса Windows; свайп-словарь работает для RU и EN в любом режиме.</p></div>' +
      '</div>' +
      '<div class="toggle-list stt-toggles">' +
        '<label class="switch-row"><span class="switch"><input type="checkbox" data-swipe-toggle="auto_cap"' + (cfg.auto_cap !== false ? ' checked' : '') + dis + '><span class="switch-track"></span></span>' +
          '<span class="switch-copy"><b>Автозаглавные буквы</b><small>Автоматически делает первую букву предложения заглавной; ручной Shift работает всегда.</small></span></label>' +
      '</div>' +
      '<div class="mini-field swipe-replies-field"><span>Быстрые ответы (через запятую)</span>' +
        '<div class="swipe-replies-row"><input type="text" class="input" id="swipe-quick-replies" maxlength="600" placeholder="По умолчанию: Ок, Хорошо, Спасибо, Да" value="' + escAttr(qr) + '"' + dis + '>' +
        '<button type="button" class="btn btn-soft btn-sm" data-swipe-save-replies="1"' + dis + '>Сохранить</button></div>' +
        '<p class="hint">До 32 фраз, каждая до 120 символов. Пустое поле возвращает стандартные ответы.</p></div>' +
      '<div class="swipe-actions"><button type="button" class="btn btn-ghost btn-sm" data-swipe-reset="1"' + dis + '>Сбросить адаптацию свайпов</button>' +
        '<span class="hint">Очищает персональную подстройку геометрии свайпов для RU/EN.</span></div>';
  }
  function refreshSwipeDom(force) {
    const host = $('#sys-swipe-body'); if (!host) return;
    const ext = (Array.isArray(state.extensions) ? state.extensions : []).find(function (e) { return e && e.id === 'swipe-keypad'; });
    const sig = JSON.stringify([state.swipeCfg, state.swipeBusy, state.swipeLoading, state.swipeError, ext ? [ext.enabled, ext.running, ext.error, ext.version, ext.valid] : null]);
    if (!force && host.dataset.sig === sig) return;
    host.dataset.sig = sig;
    host.innerHTML = swipeCardHtml();
  }
  async function loadSwipeConfig(force) {
    if (state.swipeLoading || state.sessionExpired) return;
    if (state.swipeCfg && !force) return;
    if (!state.booted) return;
    state.swipeLoading = true;
    refreshSwipeDom();
    try {
      const resp = await api('/api/swipe/config');
      if (resp && resp.config) { state.swipeCfg = resp.config; state.swipeError = null; }
    } catch (err) {
      if (!err.unauthorized) state.swipeError = 'Не удалось загрузить настройки Swipe-KeyPad: ' + (err.message || 'ошибка');
    }
    state.swipeLoading = false;
    refreshSwipeDom(true);
  }
  async function saveSwipePatch(patch, okText) {
    if (state.swipeBusy || state.sessionExpired) return;
    state.swipeBusy = true;
    state.swipeError = null;
    refreshSwipeDom(true);
    try {
      const resp = await api('/api/swipe/config', { method: 'PUT', body: patch });
      if (resp && resp.ok) {
        if (resp.config) state.swipeCfg = resp.config;
        if (Array.isArray(resp.extensions)) { state.extensions = resp.extensions; refreshExtensionsDom(true); }
        makeToast(okText || (resp.restarted ? 'Настройки Swipe-KeyPad сохранены · расширение перезапущено' : 'Настройки Swipe-KeyPad сохранены'), 'success', 2800);
      } else {
        state.swipeError = (resp && resp.error) ? resp.error : 'не удалось сохранить настройки';
        makeToast('Не удалось сохранить настройки Swipe-KeyPad: ' + state.swipeError, 'error', 6500);
      }
    } catch (err) {
      if (!err.unauthorized) {
        state.swipeError = err.message || 'нет связи с сервисом';
        makeToast('Не удалось сохранить настройки Swipe-KeyPad: ' + state.swipeError, 'error', 6500);
      }
    }
    state.swipeBusy = false;
    refreshSwipeDom(true);
  }

  function updateRecContext() {
    const d = state.display || {};
    const mode = d.mode || 'normal';
    const exe = d.cursor && d.cursor.exe ? d.cursor.exe : '';
    const fg = d.foreground && d.foreground.exe ? d.foreground.exe : '';
    const profName = d.active_profile_name || d.active_profile || 'профиль не выбран';
    setText($('#rec-context-title'), 'Рекомендации для текущего окна');
    setText($('#rec-context-desc'),
      'Активный профиль: ' + profName + (exe ? ' · курсор над ' + exe : '') + (fg ? ' · фокус в ' + fg : '') + ' · ' + modeLabel(mode) + '.');
    const badge = $('#rec-mode-badge');
    if (badge) { badge.dataset.mode = mode; setText($('#rec-mode-text'), modeLabel(mode)); }
  }

  function displaySig(d) {
    if (!d) return 'null';
    return JSON.stringify([
      d.connected, d.transport, d.mode, d.reason, d.mode_reason, d.active_profile, d.active_profile_name, d.manual,
      d.full_mode, d.has_state, d.battery, d.anti_cheat, d.cursor && d.cursor.exe, d.foreground && d.foreground.exe,
      d.inject_blocked, d.dry_run, d.ui_focused, d.enabled,
      d.inject_reason, d.inject_recent && d.inject_recent.reason,
      d.input_backend, d.input_backend_reason,
      d.mouse_driver && [d.mouse_driver.state, d.mouse_driver.version, d.mouse_driver.error, d.mouse_driver.mock],
      doomStructuralSig(d),
    ]);
  }

  function updateGamepadHeader() {
    updateStickRoles();
    const sel = $('#gp-profile-select'); if (!sel) return;
    const list = profiles();
    const d = state.display || {};
    const active = activeProfile();
    const activeId = active ? active.id : '';
    const optSig = JSON.stringify(list.map(function (p) { return [p.id, p.name, p.enabled !== false]; })) + '|' + activeId + '|' + (d.active_profile || '');
    if (optSig !== state._gpSelSig) {
      state._gpSelSig = optSig;
      const opts = [];
      if (active) {
        list.forEach(function (p) {
          opts.push('<option value="' + escAttr(p.id) + '"' + (p.id === activeId ? ' selected' : '') + '>' + esc(p.name || p.id) + (p.enabled === false ? ' · выкл' : '') + '</option>');
        });
      } else if (list.length) {
        opts.push('<option value="" selected disabled>' + esc(d.active_profile_name || d.active_profile || 'Профиль не выбран') + '</option>');
        list.forEach(function (p) {
          opts.push('<option value="' + escAttr(p.id) + '">' + esc(p.name || p.id) + (p.enabled === false ? ' · выкл' : '') + '</option>');
        });
      } else {
        opts.push('<option value="" selected disabled>Нет профилей</option>');
      }
      sel.innerHTML = opts.join('');
    }
    sel.disabled = !!state.profileBusy || !list.length;
    sel.title = active
      ? ('Активный профиль: ' + (active.name || active.id) + (d.manual ? ' (выбран вручную)' : ' (авто по окну под курсором)'))
      : 'Активный профиль не выбран';
    const autoBtn = $('#gp-auto-btn');
    if (autoBtn) {
      const isAuto = !d.manual;
      autoBtn.setAttribute('aria-pressed', isAuto ? 'true' : 'false');
      autoBtn.disabled = !!state.profileBusy || !list.length;
      autoBtn.title = isAuto ? 'Автовыбор профиля включён (по окну под курсором)' : 'Вернуть автоматический выбор профиля по окну';
    }
    const mode = d.mode || 'normal';
    const badge = $('#gp-mode-badge');
    if (badge) {
      badge.dataset.mode = mode;
      setText($('#gp-mode-text'), modeLabel(mode));
      badge.title = displayReasonText(d) || modeLabel(mode);
    }
    const cur = d.cursor && d.cursor.exe ? d.cursor.exe : '—';
    const fg = d.foreground && d.foreground.exe ? d.foreground.exe : '—';
    setText($('#gp-context'), 'Курсор: ' + cur + ' · Фокус: ' + fg);
  }

  function updateProfilesActiveMarkers() {
    if (state.screen !== 'profiles') return;
    const d = state.display || {};
    const sig = (d.active_profile || '') + '|' + (d.manual ? '1' : '0');
    if (sig === state._profActiveSig) return;
    renderProfilesList();
  }

  function syncDisplayUi(force) {
    const d = state.display || {};
    const di = doomInfo();
    if (state._doomPhase !== di.phase) {
      state._doomPhase = di.phase;
      state.doomActionError = '';
    }
    updateHeader();
    renderBanners();
    renderDoomBanner();
    updateGamepadHeader();
    updateRecContext();
    updateBackendUi();
    const wrap = $('#pad-wrap');
    if (wrap) wrap.dataset.mode = d.mode || 'normal';
    if (state.screen === 'system') updateSystemDynamicDom();
    if (state.screen === 'overlay') updateOverlayPreview();
    if (state.screen === 'profiles') updateProfilesActiveMarkers();
    const pSig = profileSig();
    const activeChanged = !!force || state._activeId !== d.active_profile || state._activeManual !== !!d.manual || state._activeProfileSig !== pSig;
    if (activeChanged) {
      state._activeId = d.active_profile;
      state._activeManual = !!d.manual;
      state._activeProfileSig = pSig;
      renderPadTags();
      renderPadExtra();
      updateInspectorIfSafe();
      renderRecMini();
      if (state.screen === 'profiles') updateProfileEditorActiveSlot();
    }
  }

  /* ---------------------------------------------------------------------- *
   *  Live stream (one NDJSON connection, ~60 Hz when values change)
   * ---------------------------------------------------------------------- */
  function normalizeLive(l) {
    l = (l && typeof l === 'object') ? l : {};
    function n(v, d) { return (typeof v === 'number' && isFinite(v)) ? v : d; }
    const touchIn = Array.isArray(l.touch) ? l.touch : [];
    return {
      lx: n(l.lx, 128), ly: n(l.ly, 128), rx: n(l.rx, 128), ry: n(l.ry, 128),
      l2: n(l.l2, 0), r2: n(l.r2, 0),
      pressed: Array.isArray(l.pressed) ? l.pressed.filter(function (x) { return typeof x === 'string'; }) : [],
      touch: [0, 1].map(function (i) {
        const t = touchIn[i] || {};
        return { active: !!t.active, x: n(t.x, 0), y: n(t.y, 0) };
      }),
      motion: (l.motion && typeof l.motion === 'object') ? {
        gyro: Array.isArray(l.motion.gyro) ? l.motion.gyro.slice(0, 3).map(function (v) { return n(v, 0); }) : [0, 0, 0],
        accel: Array.isArray(l.motion.accel) ? l.motion.accel.slice(0, 3).map(function (v) { return n(v, 0); }) : [0, 0, 0],
        timestamp: n(l.motion.timestamp, 0),
        valid: l.motion.valid !== false,
      } : null,
      aim: (l.aim && typeof l.aim === 'object') ? {
        active: !!l.aim.active,
        speed_dps: n(l.aim.speed_dps, 0),
        vx_dps: n(l.aim.vx_dps, 0),
        vy_dps: n(l.aim.vy_dps, 0),
        gain: n(l.aim.gain, 0),
      } : { active: false, speed_dps: 0, vx_dps: 0, vy_dps: 0, gain: 0 },
      full: l.full !== false,
      has_state: !!l.has_state,
      energy: (l.energy && typeof l.energy === 'object') ? {
        enabled: l.energy.enabled !== false,
        level: n(l.energy.level, 0),
        state: typeof l.energy.state === 'string' ? l.energy.state : 'active',
        label: typeof l.energy.label === 'string' ? l.energy.label : 'Активен',
        idle_secs: n(l.energy.idle_secs, 0),
      } : null,
      game_haptics: (l.game_haptics && typeof l.game_haptics === 'object') ? l.game_haptics : null,
    };
  }

  function isUsbReady(d, l) {
    return !!(d && d.connected && d.has_state && d.full_mode && d.transport === 'usb' && l && l.full !== false && l.has_state);
  }
  function isBtReady(d, l) {
    return !!(d && d.connected && d.has_state && d.transport === 'bluetooth' && l && l.has_state);
  }

  function stopLiveLoop() {
    clearTimeout(state.liveTimer); state.liveTimer = null;
    const ctrl = state.liveAbort;
    state.liveAbort = null;
    if (ctrl) { try { ctrl.abort(); } catch (_) { /* ignore */ } }
    state._liveMode = 'idle';
  }

  function startLiveLoop() {
    if (!state.booted || state.sessionExpired) return;
    if (document.visibilityState !== 'visible') return;
    openLiveStream();
  }

  function markLiveError() {
    if (state.liveError) return;
    state.liveError = true;
    state._liveSig = '';
    state.live = normalizeLive(null);
    pushElectronikaPad();
    updateConnectionHeader();
    renderBanners();
    syncPadModeUi();
    updateLiveDom();
    if (state.screen === 'system') updateSystemDynamicDom();
    if (state.screen === 'overlay') updateOverlayPreview();
  }

  // Adopt server-side config changes made outside this tab (e.g. the final X
  // after dragging the native overlay, tray actions) so the web-UI's X field
  // updates and a later local edit cannot overwrite them with stale values.
  function syncOverlayPosFields() {
    if (!state.config || !state.config.overlay) return;
    const o = state.config.overlay;
    const xf = $('#screen-overlay [data-ov-coord="x"]');
    if (xf && document.activeElement !== xf) xf.value = o.x == null ? '' : String(o.x);
    const mon = $('#screen-overlay [data-ov-monitor]');
    if (mon) mon.textContent = overlayMonitorHint(overlayCfg());
  }
  function syncExternalConfig(srvSeq) {
    if (state._cfgSyncBusy || state.sessionExpired) return;
    state._cfgSyncBusy = true;
    (async function () {
      try {
        const data = await api('/api/bootstrap');
        if (state.sessionExpired) return;
        const seq = data && data.display && typeof data.display.cfg_seq === 'number' ? data.display.cfg_seq : srvSeq;
        const hasPending = state.editSeq !== state.ackedSeq || state.saving || !!state.saveTimer || !!state.saveError;
        if (!hasPending) {
          applyBootstrap(data, { initial: false });
          if (seq != null) state._cfgSeq = seq;
        } else if (data && data.config && data.config.overlay && state.config) {
          if (!state.config.overlay || typeof state.config.overlay !== 'object') state.config.overlay = Object.assign({}, OV_DEFAULTS);
          state.config.overlay.x = data.config.overlay.x == null ? null : data.config.overlay.x;
          state.config.overlay.y = data.config.overlay.y == null ? null : data.config.overlay.y;
          syncOverlayPosFields();
          if (seq != null) state._cfgSeq = seq;
        }
      } catch (_) { /* live frames will retry */ }
      state._cfgSyncBusy = false;
      maybeSyncExternalConfig();
    })();
  }
  function maybeSyncExternalConfig() {
    const d = state.display;
    const srv = d && typeof d.cfg_seq === 'number' ? d.cfg_seq : null;
    if (srv == null) return;
    if (state._cfgSeq == null) { state._cfgSeq = srv; return; }
    if (srv === state._cfgSeq) return;
    if (state.saving || state._cfgSyncBusy) return;
    state._cfgSeq = srv;
    syncExternalConfig(srv);
  }

  function applyLiveData(data) {
    if (state.sessionExpired || !data) return;
    state.liveError = false;
    // High-frequency compact frames only carry live input. Skip display/
    // extension/update/recommendation signature work on that hot path.
    const compactOnly = !data.display && !data.recommendations && !data.save;
    if (compactOnly) {
      state.live = normalizeLive(data.live);
      pushElectronikaPad();
      handleLiveTransitions();
      updateDoomCountdown();
      updateLiveDom();
      onboardingOnLive();
      return;
    }
    if (data.display) state.display = data.display;
    if (data.locator && typeof data.locator === 'object') {
      state.locator = data.locator;
      refreshLocatorDom();
    }
    if (data.display && Array.isArray(data.display.extensions)) {
      const ej = JSON.stringify(data.display.extensions);
      if (ej !== state._extSig) {
        state._extSig = ej;
        state.extensions = data.display.extensions;
        if (state.screen === 'system') updateSystemDynamicDom();
      }
    }
    if (data.display && data.display.updates) applyUpdatesData(data.display.updates);
    if (data.battery_health && typeof data.battery_health === 'object') {
      const bhs = JSON.stringify(data.battery_health);
      if (bhs !== state._battSig) {
        state._battSig = bhs;
        state.batteryHealth = data.battery_health;
        refreshBatteryDom();
      }
    }
    if (data.save) { state.save = mergeSave(state.save, data.save); updateSavePill(); }
    let recsChanged = false;
    if (Array.isArray(data.recommendations)) {
      const rs = JSON.stringify(data.recommendations);
      if (rs !== state._recSig) {
        state._recSig = rs;
        state.recommendations = data.recommendations;
        recsChanged = true;
      }
    }
    state.live = normalizeLive(data.live);
    const sig = displaySig(state.display);
    if (sig !== state._liveSig) {
      state._liveSig = sig;
      syncDisplayUi(false);
    }
    if (recsChanged) {
      updateRecContext();
      renderRecMini();
      if (state.screen === 'recommendations') renderRecList();
    }
    maybeSyncExternalConfig();
    pushElectronikaPad();
    handleLiveTransitions();
    updateDoomCountdown();
    updateLiveDom();
    onboardingOnLive();
  }

  function openLiveStream() {
    if (!state.booted || state.sessionExpired || document.visibilityState !== 'visible') return;
    stopLiveLoop();
    const ctrl = new AbortController();
    state.liveAbort = ctrl;
    state._liveMode = 'stream';
    state._skipHudOnce = true;
    (async function () {
      try {
        const res = await fetch('/api/stream', {
          headers: { 'X-DSM-Token': state.token || '' },
          cache: 'no-store',
          credentials: 'omit',
          signal: ctrl.signal,
        });
        if (res.status === 401) { sessionExpired(); return; }
        if (!res.ok || !res.body || !res.body.getReader) throw new Error('Поток недоступен');
        const reader = res.body.getReader();
        const dec = new TextDecoder();
        let buf = '';
        while (true) {
          const chunk = await reader.read();
          if (state.liveAbort !== ctrl) return;
          if (chunk.done) break;
          buf += dec.decode(chunk.value, { stream: true });
          let idx;
          while ((idx = buf.indexOf('\n')) >= 0) {
            const line = buf.slice(0, idx).trim();
            buf = buf.slice(idx + 1);
            if (!line) continue;
            let data;
            try { data = JSON.parse(line); } catch (_) { continue; }
            if (state.liveAbort !== ctrl) return;
            applyLiveData(data);
          }
        }
        if (state.liveAbort !== ctrl) return;
        throw new Error('Поток завершён');
      } catch (err) {
        if (ctrl.signal.aborted || state.liveAbort !== ctrl) return;
        state.liveAbort = null;
        if (state.sessionExpired) return;
        markLiveError();
        if (document.visibilityState === 'visible' && state.booted) {
          clearTimeout(state.liveTimer);
          state.liveTimer = setTimeout(openLiveStream, LIVE_STREAM_RETRY_MS);
        }
      }
    })();
  }

  function setMiniDot(el, vx, vy) {
    if (!el) return;
    const dx = clamp((vx - 128) / 127, -1, 1) * 18;
    const dy = clamp((vy - 128) / 127, -1, 1) * 18;
    const key = dx.toFixed(1) + ',' + dy.toFixed(1);
    if (el.dataset.k !== key) {
      el.dataset.k = key;
      el.style.setProperty('--dx', dx.toFixed(1) + 'px');
      el.style.setProperty('--dy', dy.toFixed(1) + 'px');
    }
  }
  function updateTriggerBar(name, val, on) {
    const pct = Math.round(clamp(val, 0, 255) / 255 * 100);
    const fill = document.getElementById('live-' + name + '-fill');
    const out = document.getElementById('live-' + name + '-val');
    if (fill) {
      fill.style.setProperty('--v', pct + '%');
      if (fill.classList.contains('is-on') !== !!on) fill.classList.toggle('is-on', !!on);
    }
    setText(out, pct + '%');
  }

  function updateLiveDom() {
    if (state.booted && typeof syncPadModeUi === 'function') syncPadModeUi();
    if (state.booted && typeof trackWallpaperSecret === 'function') trackWallpaperSecret();
    const padModeNow = (state.display && state.display.mode) || 'normal';
    $$('.pad-wrap').forEach(function (w) { if (w.dataset.mode !== padModeNow) w.dataset.mode = padModeNow; });
    const l = state.live || { lx: 128, ly: 128, rx: 128, ry: 128, l2: 0, r2: 0, pressed: [], touch: [], full: true };
    const p = activeProfile();
    const l2t = p ? clampInt(num(p.l2_threshold, 96), 1, 255) : 96;
    const r2t = p ? clampInt(num(p.r2_threshold, 96), 1, 255) : 96;
    const pressed = new Set(Array.isArray(l.pressed) ? l.pressed : []);
    const l2on = (Number(l.l2) || 0) >= l2t;
    const r2on = (Number(l.r2) || 0) >= r2t;
    const shown = new Set(pressed);
    if (l2on) shown.add('l2');
    if (r2on) shown.add('r2');

    $$('.pad-wrap .pad-zone').forEach(function (z) {
      const src = z.dataset.source;
      const on = src === 'l2' ? (l2on || pressed.has('l2')) : src === 'r2' ? (r2on || pressed.has('r2')) : pressed.has(src);
      if (z.classList.contains('is-pressed') !== on) z.classList.toggle('is-pressed', on);
    });

    setMiniDot($('#live-lstick-dot'), num(l.lx, 128), num(l.ly, 128));
    setMiniDot($('#live-rstick-dot'), num(l.rx, 128), num(l.ry, 128));
    updateTriggerBar('l2', num(l.l2, 0), l2on);
    updateTriggerBar('r2', num(l.r2, 0), r2on);

    for (let i = 0; i < 2; i++) {
      const el = document.getElementById('live-touch-' + i);
      if (!el) continue;
      const t = (l.touch && l.touch[i]) || { active: false, x: 0, y: 0 };
      const active = !!t.active;
      if (el.classList.contains('is-active') !== active) el.classList.toggle('is-active', active);
      if (active) {
        el.style.setProperty('--tx', (clamp(num(t.x, 0) / 1920, 0, 1) * 100).toFixed(1) + '%');
        el.style.setProperty('--ty', (clamp(num(t.y, 0) / 1079, 0, 1) * 100).toFixed(1) + '%');
      }
    }

    const names = Array.from(shown);
    const sig = names.join('|');
    if (sig !== state._pressedSig) {
      state._pressedSig = sig;
      const host = $('#live-pressed');
      if (host) {
        host.innerHTML = names.length
          ? names.map(function (id) { return '<span class="pressed-chip">' + esc(sourceLabel(id)) + '</span>'; }).join('')
          : '<span class="muted">—</span>';
      }
    }

    const dot = $('#live-dot'), note = $('#live-note');
    if (dot && note) {
      let st = '', nt = '';
      if (state.liveError) { st = 'is-off'; nt = 'нет связи с сервисом'; }
      else if (!state.live) { st = ''; nt = 'ожидание данных'; }
      else if (state.display && state.display.connected === false) { st = ''; nt = uiLang() === 'en' ? 'gamepad not found' : 'геймпад не найден'; }
      else if (state.display && state.display.has_state === false) { st = ''; nt = 'ожидание первого отчёта'; }
      else { st = 'is-live'; nt = (state._liveMode === 'stream' ? 'поток · до 60 Гц' : 'опрос 5 раз в секунду') + (l.full === false ? ' · простой режим' : ''); }
      if (dot.dataset.state !== st) {
        dot.classList.remove('is-live', 'is-off');
        if (st) dot.classList.add(st);
        dot.dataset.state = st;
      }
      setText(note, nt);
    }
    refreshGyroCard();
    updateEnergyDom();
    updateGameHapticsDom();
    refreshGamepadDiagram();
  }

  /* ====================================================================== *
   *  ONBOARDING (step 1 connect -> step 2 live echo) + HUD perimeter
   * ====================================================================== */
  const OB_DS_ART = "<defs><radialGradient id=\"dsPhotoShadow\" cx=\"0.5\" cy=\"0.5\" r=\"0.5\"><stop offset=\"0\" stop-color=\"rgba(0,0,0,0.50)\"/><stop offset=\"0.58\" stop-color=\"rgba(0,0,0,0.24)\"/><stop offset=\"1\" stop-color=\"rgba(0,0,0,0)\"/></radialGradient></defs><ellipse cx=\"280\" cy=\"390\" rx=\"186\" ry=\"15\" fill=\"url(#dsPhotoShadow)\"/><image href=\"/dualsense-reference.png\" x=\"30\" y=\"54\" width=\"500\" height=\"334.5\" preserveAspectRatio=\"xMidYMid meet\"/>"
  const OB_XB_ART = "<defs><radialGradient id=\"xbPhotoShadow\" cx=\"0.5\" cy=\"0.5\" r=\"0.5\"><stop offset=\"0\" stop-color=\"rgba(0,0,0,0.52)\"/><stop offset=\"0.58\" stop-color=\"rgba(0,0,0,0.24)\"/><stop offset=\"1\" stop-color=\"rgba(0,0,0,0)\"/></radialGradient></defs><ellipse cx=\"280\" cy=\"390\" rx=\"190\" ry=\"15\" fill=\"url(#xbPhotoShadow)\"/><image href=\"/xbox-reference.png\" x=\"30\" y=\"42\" width=\"500\" height=\"355.5\" preserveAspectRatio=\"xMidYMid meet\"/>"
  const OB_DARK_ART = "<defs>\n      <linearGradient id=\"obDarkCore\" x1=\"0\" y1=\"0\" x2=\"0\" y2=\"1\"><stop offset=\"0\" stop-color=\"#0D1A2E\"/><stop offset=\"0.42\" stop-color=\"#07101D\"/><stop offset=\"1\" stop-color=\"#030812\"/></linearGradient>\n      <filter id=\"obTopLineGlow\" x=\"-30%\" y=\"-120%\" width=\"160%\" height=\"340%\"><feGaussianBlur stdDeviation=\"2.8\" result=\"b\"/><feMerge><feMergeNode in=\"b\"/><feMergeNode in=\"SourceGraphic\"/></feMerge></filter>\n    </defs><path d=\"M 280 150 C 244 142, 200 142, 166 154 C 128 168, 102 198, 94 240 C 88 278, 88 322, 102 356 C 114 388, 138 398, 160 380 C 180 362, 190 332, 216 320 C 236 311, 324 311, 344 320 C 370 332, 380 362, 400 380 C 422 398, 446 388, 458 356 C 472 322, 472 278, 466 240 C 458 198, 432 168, 394 154 C 360 142, 316 142, 280 150 Z\" fill=\"url(#obDarkCore)\" stroke=\"#2B558E\" stroke-width=\"1.8\"/><path d=\"M 280 150 C 244 142, 200 142, 166 154 C 128 168, 102 198, 94 240 C 88 278, 88 322, 102 356 C 114 388, 138 398, 160 380 C 180 362, 190 332, 216 320 C 236 311, 324 311, 344 320 C 370 332, 380 362, 400 380 C 422 398, 446 388, 458 356 C 472 322, 472 278, 466 240 C 458 198, 432 168, 394 154 C 360 142, 316 142, 280 150 Z\" fill=\"none\" stroke=\"rgba(95,170,255,0.24)\" stroke-width=\"1.1\" transform=\"translate(0, 1.5)\"/><g opacity=\"0.12\" fill=\"#223E68\"><circle cx=\"152\" cy=\"226\" r=\"22\"/><circle cx=\"408\" cy=\"224\" r=\"24\"/><circle cx=\"218\" cy=\"286\" r=\"27\"/><circle cx=\"342\" cy=\"286\" r=\"27\"/></g><path d=\"M 128 172 C 168 149, 226 144, 280 152 C 334 144, 392 149, 432 172\" fill=\"none\" stroke=\"#E4F6FF\" stroke-width=\"2.6\" stroke-linecap=\"round\" filter=\"url(#obTopLineGlow)\"/><path d=\"M 154 160 C 196 150, 240 150, 280 156 C 320 150, 364 150, 406 160\" fill=\"none\" stroke=\"#6AC4FF\" stroke-width=\"1.5\" stroke-linecap=\"round\" opacity=\"0.8\"/><path d=\"M 104 214 C 114 188, 130 174, 156 162 M 456 214 C 446 188, 430 174, 404 162\" fill=\"none\" stroke=\"#8AD2FF\" stroke-width=\"1.5\" stroke-linecap=\"round\" opacity=\"0.5\"/>";
  const OB_DS_OUTLINE = "M 280 146 C 248 138, 214 136, 184 144 C 146 154, 118 172, 104 210 C 92 244, 88 292, 94 334 C 99 370, 116 398, 140 392 C 164 386, 176 354, 196 334 C 214 318, 238 318, 280 318 C 322 318, 346 318, 364 334 C 384 354, 396 386, 420 392 C 444 398, 461 370, 466 334 C 472 292, 468 244, 456 210 C 442 172, 414 154, 376 144 C 346 136, 312 138, 280 146 Z";
  const OB_XB_OUTLINE = "M 280 146 C 236 138, 186 136, 148 152 C 110 168, 88 198, 82 242 C 76 286, 76 330, 92 364 C 106 394, 130 402, 150 386 C 170 370, 182 338, 206 320 C 224 307, 248 306, 280 306 C 312 306, 336 307, 354 320 C 378 338, 390 370, 410 386 C 430 402, 454 394, 468 364 C 484 330, 484 286, 478 242 C 472 198, 450 168, 412 152 C 374 136, 324 138, 280 146 Z";
  const OB_DARK_OUTLINE = "M 280 150 C 244 142, 200 142, 166 154 C 128 168, 102 198, 94 240 C 88 278, 88 322, 102 356 C 114 388, 138 398, 160 380 C 180 362, 190 332, 216 320 C 236 311, 324 311, 344 320 C 370 332, 380 362, 400 380 C 422 398, 446 388, 458 356 C 472 322, 472 278, 466 240 C 458 198, 432 168, 394 154 C 360 142, 316 142, 280 150 Z";
  const OB_ART_BY_KIND = { dualsense: OB_DS_ART, xbox: OB_XB_ART };

  function onboardingModelKind() {
    const k = (state.display && state.display.controller_kind) || '';
    if (k === 'xbox_wireless' || k === 'xbox') return 'xbox';
    if (k === 'dualsense' || k === 'dualsense_edge') return 'dualsense';
    return 'neutral';
  }
  function obCodeStop() {
    if (ob.codeRaf) { cancelAnimationFrame(ob.codeRaf); ob.codeRaf = null; }
  }
  function obCodeStart() {
    if (ob.codeRaf || prefersReducedMotion()) return;
    const cv = $('#ob-code-canvas'); if (!cv || !cv.getContext) return;
    const ctx = cv.getContext('2d'); if (!ctx) return;
    let w = 0, h = 0, cols = 0, drops = [], speeds = [], dpr = 1, lastTick = 0;
    const glyphs = ['0','1','7','3','A','X','F','9','ｱ','ｲ','ｳ','ｴ','ｵ','ｶ','ｷ','ｸ','ｹ','ｺ','ｻ','ｼ','ｽ','ｾ','ｿ','ﾀ','ﾁ','ﾂ'];
    function resize() {
      const r = cv.getBoundingClientRect();
      dpr = Math.min(1.5, window.devicePixelRatio || 1);
      w = Math.max(1, Math.round(r.width * dpr)); h = Math.max(1, Math.round(r.height * dpr));
      const newCols = Math.max(8, Math.floor(w / (15 * dpr)));
      if (cv.width !== w || cv.height !== h) { cv.width = w; cv.height = h; }
      if (newCols !== cols || !drops.length) {
        cols = newCols;
        drops = []; speeds = [];
        for (let i = 0; i < cols; i++) { drops.push(Math.random() * (h / (17 * dpr))); speeds.push(0.45 + Math.random() * 0.75); }
      }
    }
    resize();
    ob._codeLastResize = Date.now();
    function frame(ts) {
      const art = $('#ob-art-host');
      const onb = $('#onboarding');
      const ph = art ? art.dataset.obPhase : '';
      if (!art || (ph !== 'dark' && ph !== 'rainbow') || (onb && onb.hidden) || document.hidden) { ob.codeRaf = null; return; }
      ob.codeRaf = requestAnimationFrame(frame);
      if (ts - lastTick < 38) return; // ~26 fps ambient layer
      lastTick = ts;
      if (Date.now() - (ob._codeLastResize || 0) > 2000) { ob._codeLastResize = Date.now(); resize(); }
      const stepY = 17 * dpr;
      // Theme-aware rain: luminous green on the dark stage, deep ink-blue glyphs
      // on the light ice stage (kept cheap: one attribute read per frame).
      const lightStage = document.documentElement.dataset.theme === 'light';
      const headInk = lightStage ? 'rgba(18, 96, 196, 0.82)' : 'rgba(196, 255, 216, 0.92)';
      const tailInk = lightStage ? 'rgba(20, 104, 210, ' : 'rgba(42, 236, 120, ';
      const tailPeak = lightStage ? 0.42 : 0.55;
      ctx.clearRect(0, 0, w, h);
      ctx.font = (13 * dpr) + 'px monospace';
      ctx.textAlign = 'center';
      for (let c = 0; c < cols; c++) {
        const x = (c + 0.5) * (w / cols);
        const headRow = drops[c];
        const len = 9 + (c % 5);
        for (let k = 0; k < len; k++) {
          const yy = (headRow - k) * stepY; // heads travel TOP -> BOTTOM (y increases)
          if (yy < -stepY || yy > h + stepY) continue;
          const fade = 1 - (k / len);
          if (k === 0) {
            ctx.fillStyle = headInk;
          } else {
            ctx.fillStyle = tailInk + (tailPeak * fade).toFixed(3) + ')';
          }
          const idx = Math.floor((c * 7 + Math.floor(ts / 140) * (k % 2 ? 1 : 3) + k * 3)) % glyphs.length;
          ctx.fillText(glyphs[(idx + glyphs.length) % glyphs.length], x, yy);
        }
        drops[c] += speeds[c] * 0.85;
        if (headRow * stepY - len * stepY > h) drops[c] = -Math.random() * 12;
      }
    }
    ob.codeRaf = requestAnimationFrame(frame);
  }
  function positionObAurora() {
    const onb = $('#onboarding');
    const au = $('#ob-aurora');
    if (!onb || !au || onb.hidden) return;
    if (!ob._auroraResizeBound) {
      ob._auroraResizeBound = true;
      window.addEventListener('resize', positionObAurora);
    }
    // While a flip-over animation runs, the stage is 3D-transformed and
    // getBoundingClientRect()/getScreenCTM() return projected coordinates:
    // keep the last layout-true position and refresh once the flip is over.
    const appEl = $('#app');
    const appFlipping = !!(appEl && !appEl.hidden && /\bis-flip/.test(appEl.className));
    if (/\bis-flip/.test(onb.className) || appFlipping) return;
    const svg = $('#ob-svg-rim') || $('#ob-svg');
    const rim = $('#obRimLine');
    const wrap = $('#ob-stage-wrap');
    const wr = wrap ? wrap.getBoundingClientRect() : null;
    let cxSvg = 280, cySvg = 238, wSvg = 380;
    try {
      if (rim && rim.getAttribute('d')) {
        const bb = rim.getBBox();
        if (bb && bb.width > 10) {
          cxSvg = bb.x + bb.width / 2;
          cySvg = bb.y + bb.height / 2;
          wSvg = bb.width;
        }
      }
    } catch (_) {}
    let sx = (wr ? wr.left + wr.width / 2 : window.innerWidth * 0.68);
    let sy = (wr ? wr.top + wr.height / 2 : window.innerHeight * 0.5);
    try {
      const ctm = svg && svg.getScreenCTM();
      if (ctm) {
        const pt = svg.createSVGPoint();
        pt.x = cxSvg; pt.y = cySvg;
        const sp = pt.matrixTransform(ctm);
        if (isFinite(sp.x) && isFinite(sp.y) && (sp.x !== 0 || sp.y !== 0)) { sx = sp.x; sy = sp.y; }
      }
    } catch (_) {}
    const scaleX = wr && wr.width > 10 ? (wr.width / 560) : 1;
    const wScreen = wSvg * scaleX;
    // The ambient square holds the annular aurora + keynote rays: it reaches
    // beyond the silhouette (mask fades out at 84% of the half-size) without
    // flooding the copy column on 1440 px and still fits a 390 px phone.
    const pxSize = Math.max(520, Math.min(wScreen * 2.5, window.innerWidth * 1.2));
    au.style.left = Math.round(sx) + 'px';
    au.style.top = Math.round(sy) + 'px';
    au.style.width = Math.round(pxSize) + 'px';
  }
  function setObPhase(phase) {
    const art = $('#ob-art-host');
    if (art && art.dataset.obPhase !== phase) art.dataset.obPhase = phase;
    const onb = $('#onboarding');
    if (onb && onb.dataset.obPhase !== phase) onb.dataset.obPhase = phase;
    if (phase === 'dark' || phase === 'rainbow') obCodeStart(); else obCodeStop();
    positionObAurora();
    requestAnimationFrame(positionObAurora);
  }
  function obPrepareArt(kind) {
    const k = (kind === 'dualsense' || kind === 'xbox') ? kind : 'neutral';
    const wrap = $('#ob-stage-wrap');
    if (wrap && wrap.dataset.model !== k) wrap.dataset.model = k;
    const specific = $('#ob-svg-specific');
    if (specific && k !== 'neutral' && specific.dataset.rendered !== k) {
      specific.innerHTML = OB_ART_BY_KIND[k];
      specific.dataset.rendered = k;
    }
    const dark = $('#ob-svg-dark');
    if (dark && dark.dataset.rendered !== '1') { dark.innerHTML = OB_DARK_ART; dark.dataset.rendered = '1'; }
    // The unknown controller rim follows the dark silhouette contour exactly
    // (same path as OB_DARK_ART), so the iridescent line hugs the silhouette.
    const d = k === 'dualsense' ? OB_DS_OUTLINE : k === 'xbox' ? OB_XB_OUTLINE : OB_DARK_OUTLINE;
    const l1 = $('#obRimLine'), l2 = $('#obRimSoft');
    if (l1) l1.setAttribute('d', d);
    if (l2) l2.setAttribute('d', d);
    positionObAurora();
  }
  function cancelObKindWait() {
    clearTimeout(ob.kindTimer); ob.kindTimer = null;
  }
  function cancelObReveal(resetPhase) {
    ob.revealToken = (ob.revealToken || 0) + 1;
    clearTimeout(ob.rainbowTimer); ob.rainbowTimer = null;
    clearTimeout(ob.revealTimer); ob.revealTimer = null;
    cancelObKindWait();
    ob.revealing = false;
    if (resetPhase) { setObPhase('dark'); obPrepareArt('neutral'); } else { obCodeStop(); }
  }
  // Step 1 reveal waits until the program has confirmed WHICH controller is
  // connected (display.controller_kind -> DualSense / Xbox family). If the first
  // live frame does not carry a specific kind yet, wait briefly for the next
  // frames and fall back to the neutral silhouette afterwards.
  function startObRevealWhenConfirmed(transport) {
    cancelObKindWait();
    if (onboardingModelKind() !== 'neutral') { startObRevealSequence(transport); return; }
    const token = ++ob.revealToken;
    ob.revealing = false;
    ob.kindTimer = setTimeout(function () {
      ob.kindTimer = null;
      if (token !== ob.revealToken) return;
      if (!ob.active || ob.step !== 1 || !isLinkReady()) return;
      startObRevealSequence(transport);
    }, OB_KIND_CONFIRM_MS);
  }
  function maybeCompleteObKindConfirm(tr) {
    if (!ob.kindTimer || !ob.active || ob.step !== 1) return;
    if (onboardingModelKind() === 'neutral') return;
    cancelObKindWait();
    startObRevealSequence(tr);
  }
  // A later live frame can confirm the kind after the fallback kick-off: swap
  // the silhouette/photo while the reveal is still in its rainbow window.
  function syncObRevealKind() {
    if (!ob.revealing) return;
    const art = $('#ob-art-host');
    if (!art || art.dataset.obPhase !== 'rainbow') return;
    const k = onboardingModelKind();
    if (k === 'neutral' || k === ob._revealKind) return;
    ob._revealKind = k;
    obPrepareArt(k);
    renderOnboarding();
  }
  function startObRevealSequence(transport) {
    if (ob.revealing) return;
    if (!ob.active || ob.step !== 1) showConnectStep1({ instant: true, noFocus: true });
    stopOnboardingTimers();
    cancelObKindWait();
    ob.revealing = true;
    ob.hintWarn = false;
    const kind = onboardingModelKind();
    ob._revealKind = kind;
    obPrepareArt(kind);
    const token = ++ob.revealToken;
    setObPhase('rainbow');
    renderOnboarding();
    obAnnounce(uiLang() === 'en' ? 'Controller detected. Model reveal started.' : 'Геймпад найден. Начался показ модели.');
    ob.rainbowTimer = setTimeout(function () {
      ob.rainbowTimer = null;
      if (token !== ob.revealToken || !ob.revealing) return;
      if (!ob.active || ob.step !== 1 || !isLinkReady()) { cancelObReveal(true); if (ob.active && ob.step === 1) renderOnboarding(); return; }
      setObPhase('light');
      renderOnboarding();
    }, OB_REVEAL_LIGHT_AT_MS);
    ob.revealTimer = setTimeout(function () {
      ob.revealTimer = null;
      if (token !== ob.revealToken || !ob.revealing) return;
      if (!ob.active || ob.step !== 1 || !isLinkReady()) { cancelObReveal(true); if (ob.active && ob.step === 1) renderOnboarding(); return; }
      ob.revealing = false;
      setObPhase('model');
      // 20-frame flip to Step 2 (333 ms); total sequence 2.6 s + 0.333 s = ~2.93 s.
      applyLinkDestination('verify', transport);
      const box = $('#onboarding');
      if (box && box.classList.contains('is-flip-20f')) box.classList.remove('is-flip-20f');
      if (box) {
        void box.offsetWidth;
        box.classList.add('is-flip-20f');
        setTimeout(function () {
          const b = $('#onboarding');
          if (b) b.classList.remove('is-flip-20f');
          positionObAurora();
        }, OB_FLIP_20F_MS + 80);
      }
    }, OB_REVEAL_RAINBOW_MS);
  }

  function onboardingStage() {
    const s = state.config && state.config.app && state.config.app.onboarding;
    return s || 'not_started';
  }
  function persistOnboardingStage(stage) {
    if (!state.config) return;
    if (!state.config.app) state.config.app = {};
    if (state.config.app.onboarding === stage) return;
    state.config.app.onboarding = stage;
    scheduleSave();
    flushSaveNow();
  }
  function obAnnounce(text) { setText($('#ob-live-status'), text || ''); }
  function stopOnboardingTimers() {
    clearTimeout(ob.probeTimer); ob.probeTimer = null;
    clearTimeout(ob.hintTimer); ob.hintTimer = null;
    cancelObKindWait();
    cancelObReveal(false);
  }
  function onboardingFinished() {
    const s = onboardingStage();
    return s === 'done' || s === 'dismissed';
  }
  function isLinkReady() {
    return isUsbReady(state.display, state.live) || isBtReady(state.display, state.live);
  }
  function linkTransport() {
    if (isUsbReady(state.display, state.live)) return 'usb';
    if (isBtReady(state.display, state.live)) return 'bt';
    return 'none';
  }
  function startOnboardingProbe() {
    if (!state.booted || !state.config) return;
    clearTimeout(ob.probeTimer);
    ob.probeDone = false;
    ob.probeTimer = setTimeout(function () {
      ob.probeTimer = null;
      finishOnboardingProbe();
    }, ONBOARDING_PROBE_MS);
  }
  function finishOnboardingProbe() {
    if (ob.probeDone) return;
    if (ob.probeTimer) { clearTimeout(ob.probeTimer); ob.probeTimer = null; }
    if (!state.live) state.live = normalizeLive(null);
    const ready = isLinkReady();
    const tr = linkTransport();
    state._prevLinkReady = ready;
    if (tr !== 'none') state._lastTransport = tr;
    state._skipHudOnce = false;
    ob.probeDone = true;
    hideBootOverlay();
    if (!state.booted || !state.config) return;
    const d = state.display || {};
    if (d.anti_cheat && d.anti_cheat.passive) { startShellBootIfNeeded(); return; } // app remains visible with the passive banner
    if (ready) {
      // Connection is already present when the UI opens: no transition
      // animation, just show the right surface immediately.
      if (onboardingFinished()) { startShellBootIfNeeded(); return; }
      if (document.visibilityState === 'visible' && document.hasFocus() && !prefersReducedMotion()) {
        showConnectStep1({ instant: true, noFocus: true });
        startHudBoot(tr);
        startObRevealWhenConfirmed(tr);
      } else {
        showVerifyStep2(tr, { instant: true });
      }
    } else {
      // Step 1 is the automatic gate whenever no gamepad data arrives.
      showConnectStep1({ instant: false });
    }
  }
  function onboardingProbeNeedsCover() {
    const d = state.display || {};
    const passive = !!(d.anti_cheat && d.anti_cheat.passive);
    return !passive;
  }
  function startObHintTimer() {
    clearTimeout(ob.hintTimer);
    ob.hintTimer = setTimeout(function () {
      ob.hintTimer = null;
      if (!ob.active || ob.step !== 1) return;
      ob.checking = false;
      ob.hintWarn = true;
      renderOnboarding();
    }, ONBOARDING_HINT_MS);
  }
  function focusObPrimary() {
    // Step 1 has a single visible action ("Настроить без геймпада"); Step 2's
    // primary ("Открыть настройки") is hidden on Step 1.
    const sec = $('#ob-secondary');
    const p = (sec && !sec.hidden) ? sec : $('#ob-primary');
    if (p && !p.hidden && !p.disabled) {
      try { p.focus({ preventScroll: true }); } catch (_) { try { p.focus(); } catch (__) {} }
    }
  }
  function clearObSurfaceClasses(box) {
    if (!box) return;
    box.classList.remove('is-usb', 'is-bt', 'is-responded', 'is-checking', 'is-instant', 'is-flip-out', 'is-flip-in', 'is-flip-back-out', 'is-flip-back-in');
  }
  function clearFlipClasses() {
    const box = $('#onboarding');
    if (box) box.classList.remove('is-flip-out', 'is-flip-in', 'is-flip-back-out', 'is-flip-back-in');
    const app = $('#app');
    if (app) app.classList.remove('is-flip-out', 'is-flip-in', 'is-flip-back-out', 'is-flip-back-in', 'is-link-out');
    ob.flipping = false;
  }

  function showConnectStep1(opts) {
    opts = opts || {};
    stopOnboardingTimers();
    clearTimeout(ob.reverseTimer); ob.reverseTimer = null;
    ob.active = true;
    ob.step = 1;
    ob.via = '';
    ob.online = false;
    ob.checking = false;
    ob.hintWarn = false;
    ob.responded = false;
    ob.responseSummary = '';
    ob.baseline = null;
    ob.enteredAt = Date.now();
    const box = $('#onboarding'), app = $('#app');
    if (box) {
      box.hidden = false;
      clearObSurfaceClasses(box);
      if (opts.instant) box.classList.add('is-instant');
      if (opts.reverse) {
        // Reverse flip-over: step 1 comes back from the opposite side of the
        // forward flip, continuing the mirrored rotation back to rest.
        void box.offsetWidth;
        box.classList.add('is-flip-back-in');
        ob.reverseTimer = setTimeout(function () {
          ob.reverseTimer = null;
          if (box) box.classList.remove('is-flip-back-in');
          positionObAurora();
        }, FLIP_BACK_IN_MS + 80);
      }
    }
    if (app) { app.hidden = true; app.classList.remove('is-flip-out', 'is-flip-in', 'is-flip-back-out', 'is-flip-back-in', 'is-link-out'); }
    document.body.classList.add('is-onboarding');
    setObPhase('dark');
    obPrepareArt('neutral');
    renderOnboarding();
    obAnnounce(obT('Шаг 1 из 2. Подключение геймпада.', 'Step 1 of 2. Connect a gamepad.'));
    if (!opts.noFocus) focusObPrimary();
    startObHintTimer();
  }

  function showVerifyStep2(via, opts) {
    opts = opts || {};
    stopOnboardingTimers();
    clearTimeout(ob.reverseTimer); ob.reverseTimer = null;
    ob.active = true;
    ob.step = 2;
    ob.via = via === 'bt' ? 'bt' : 'usb';
    ob.online = true;
    ob.checking = false;
    ob.hintWarn = false;
    ob.responded = false;
    ob.responseSummary = '';
    ob.baseline = null;
    ob.enteredAt = Date.now();
    const box = $('#onboarding'), app = $('#app');
    if (box) {
      box.hidden = false;
      clearObSurfaceClasses(box);
      box.classList.add(ob.via === 'bt' ? 'is-bt' : 'is-usb');
      if (opts.instant) box.classList.add('is-instant');
    }
    if (app) { app.hidden = true; app.classList.remove('is-flip-out', 'is-flip-in', 'is-flip-back-out', 'is-flip-back-in', 'is-link-out'); }
    document.body.classList.add('is-onboarding');
    if (!onboardingFinished()) persistOnboardingStage('step2');
    obPrepareArt(onboardingModelKind());
    setObPhase('model');
    renderOnboarding();
    obAnnounce((ob.via === 'bt' ? 'Bluetooth' : 'USB-C') + (uiLang() === 'en' ? '. Step 2 of 2. Live check.' : '. Шаг 2 из 2. Проверка отклика.'));
  }

  function ensureAppSurface() {
    stopOnboardingTimers();
    clearTimeout(ob.reverseTimer); ob.reverseTimer = null;
    ob.active = false;
    ob.step = 0;
    ob.via = '';
    ob.online = false;
    ob.checking = false;
    ob.hintWarn = false;
    ob.responded = false;
    ob.baseline = null;
    const box = $('#onboarding');
    if (box) { box.hidden = true; clearObSurfaceClasses(box); }
    const app = $('#app');
    if (app) { app.hidden = false; app.classList.remove('is-flip-out', 'is-flip-in', 'is-flip-back-out', 'is-flip-back-in', 'is-link-out'); }
    document.body.classList.remove('is-onboarding');
    startShellBootIfNeeded();
  }

  function focusActiveNav() {
    const active = $('#nav .nav-item.is-active');
    if (active) { try { active.focus({ preventScroll: true }); } catch (_) { /* ignore */ } }
  }

  function finishOnboarding() {
    if (!ob.active) return;
    persistOnboardingStage('done');
    ensureAppSurface();
    clearFlipClasses();
    ob.bypassed = false;
    go(uiVariant() === 'playstation' ? 'simple' : 'gamepad', { keepScroll: true, initial: false });
    obAnnounce(obT('Геймпад готов. Открыты настройки.', 'Gamepad ready. Settings are open.'));
    focusActiveNav();
  }

  // Temporary session bypass ("Настроить без геймпада" / "Пропустить"): lets
  // the user look at settings while no gamepad is connected. The next
  // connection event still runs the normal animation -> verify/app flow.
  function bypassOnboarding() {
    cancelLinkFlow();
    clearHudTimers();
    const hud = $('#hud-layer');
    if (hud) hud.classList.remove('is-booting', 'is-shutting', 'is-idle', 'is-done', 'is-reduced');
    clearFlipClasses();
    ensureAppSurface();
    ob.bypassed = true;
    go(uiVariant() === 'playstation' ? 'simple' : 'gamepad', { keepScroll: true, initial: false });
    obAnnounce('');
    focusActiveNav();
  }
  function setObStatus(stateName, text) {
    const el = $('#ob-status');
    if (el) el.dataset.state = stateName;
    setText($('#ob-status-text'), text);
  }
  // Onboarding localization: every onboarding string is produced in the final
  // language synchronously (no reliance on the async DOM translator), so Step 1
  // can never flicker or mix RU/EN while live frames and timers re-render it.
  function obT(ru, en) {
    if (uiLang() !== 'en') return ru;
    if (en != null) return en;
    try { return (window.DSM_I18N && typeof window.DSM_I18N.t === 'function') ? window.DSM_I18N.t(ru) : ru; } catch (_) { return ru; }
  }
  function renderOnboarding() {
    if (!ob.active) return;
    const box = $('#onboarding');
    const title = $('#ob-title'), hint = $('#ob-hint'), primary = $('#ob-primary'), secondary = $('#ob-secondary');
    const echo = $('#ob-echo'), echoTitle = $('#ob-echo-title'), echoText = $('#ob-echo-text'), echoChips = $('#ob-echo-chips');
    if (!title || !hint || !primary || !secondary) return;
    const paused = isPaused();
    const themePref = (state.config && state.config.app && state.config.app.ui_theme) || 'auto';
    $$('#ob-theme-seg [data-ob-theme]').forEach(function (b) {
      const on = b.dataset.obTheme === themePref;
      b.classList.toggle('is-active', on);
      b.setAttribute('aria-pressed', on ? 'true' : 'false');
    });
    const obThemeHint = $('#ob-theme-hint');
    if (obThemeHint) obThemeHint.textContent = obT(
      'В системе сейчас ' + (darkMq.matches ? 'тёмная' : 'светлая') + ' тема — «Как в системе» следует за Windows',
      'Windows is currently ' + (darkMq.matches ? 'dark' : 'light') + ' theme — Auto follows Windows');
    if (box) box.dataset.obStep = ob.step === 1 ? '1' : '2';
    if (ob.step === 1) {
      if (echo) echo.hidden = true;
      primary.hidden = true;
      secondary.hidden = false;
      if (box) box.classList.remove('is-usb', 'is-bt', 'is-checking');
      setText(title, obT('Подключите геймпад', 'Connect a gamepad'));
      // During the reveal the scene speaks for itself: no caption text.
      hint.hidden = !!ob.revealing;
      if (!ob.revealing) {
        const h = ob.hintWarn
          ? obT('Пока не видим геймпад. Проверьте, что кабель вставлен до щелчка и поддерживает передачу данных, а не только зарядку. Можно подключиться и по Bluetooth.', 'No gamepad detected yet. Check that the cable is fully inserted and supports data transfer, not just charging. You can also connect via Bluetooth.')
          : obT('Вставьте кабель в геймпад и компьютер или включите Bluetooth. Как только пойдут данные, интерфейс оживёт.', 'Plug the cable into the gamepad and computer or turn on Bluetooth. As soon as data arrives, the interface comes alive.');
        setText(hint, h);
      }
      setText(secondary, obT('Настроить без геймпада', 'Configure without a gamepad'));
      if (ob.revealing) setObStatus('bt', linkTransport() === 'usb' ? obT('USB-C · модель определена', 'USB-C · model detected') : obT('Bluetooth · модель определена', 'Bluetooth · model detected'));
      else setObStatus('wait', obT('Ожидание геймпада', 'Waiting for gamepad'));
      return;
    }

    // Step 2: the real link is established; watch for live input.
    const online = isLinkReady();
    ob.online = online;
    if (box) {
      box.classList.remove('is-checking');
      box.classList.toggle('is-usb', ob.via === 'usb');
      box.classList.toggle('is-bt', ob.via === 'bt');
      box.classList.toggle('is-responded', !!ob.responded);
    }
    hint.hidden = false;
    primary.hidden = false;
    secondary.hidden = true;
    if (echo) echo.hidden = false;
    setText(title, ob.responded ? obT('Отклик есть. Всё работает', 'Response received. Everything works')
      : (online ? obT('Геймпад на связи', 'Gamepad connected') : obT('Связь потеряна', 'Connection lost')));
    let h;
    if (!online) {
      h = obT('Подключите геймпад снова — проверка продолжится автоматически.', 'Reconnect the gamepad — the check will continue automatically.');
    } else if (paused) {
      h = obT('Ввод на паузе. Нажмите «Продолжить» в приложении или проверьте отклик после возобновления.', 'Input is paused. Press “Resume” in the app or check the response after resuming.');
    } else if (ob.responded) {
      h = obT('Ввод приходит с геймпада. Можно переходить к настройке.', 'Input is coming from the gamepad. You can proceed to setup.');
    } else if (ob.via === 'bt' && state.display && state.display.full_mode === false) {
      h = obT('Bluetooth, простой режим: доступны кнопки и стики. Тачпад и заряд — по кабелю.', 'Bluetooth, simple mode: buttons and sticks are available. Touchpad and charging require a cable.');
    } else {
      h = obT('Нажмите × или сдвиньте любой стик — отклик появится здесь.', 'Press × or move either stick — the response will appear here.');
    }
    setText(hint, h);
    if (echoTitle && echoText) {
      if (!online) { setText(echoTitle, obT('Связь потеряна', 'Connection lost')); setText(echoText, obT('Ждём восстановления подключения…', 'Waiting for the connection to return…')); }
      else if (ob.responded) { setText(echoTitle, obT('Отклик есть. Всё работает', 'Response received. Everything works')); setText(echoText, obT('Получено: ', 'Received: ') + ob.responseSummary); }
      else { setText(echoTitle, obT('Ждём отклик…', 'Waiting for response…')); setText(echoText, obT('Нажмите × или сдвиньте любой стик.', 'Press × or move either stick.')); }
    }
    if (echoChips) {
      const chips = ob.responded ? ob.responseSummary.split(' · ').filter(Boolean) : [];
      const sig = chips.join('|');
      if (echoChips.dataset.sig !== sig) {
        echoChips.dataset.sig = sig;
        echoChips.innerHTML = chips.map(function (c) { return '<span class="ob-chip">' + esc(obT(c)) + '</span>'; }).join('');
      }
    }
    setText(primary, obT('Открыть настройки', 'Open settings'));
    primary.disabled = !(online && ob.responded);
    if (ob.via === 'bt') setObStatus(online ? 'bt' : 'off', online ? obT('Bluetooth · связь установлена', 'Bluetooth · connected') : obT('Bluetooth · отключён', 'Bluetooth · disconnected'));
    else setObStatus(online ? 'ok' : 'off', online ? obT('USB-C · связь установлена', 'USB-C · connected') : obT('USB-C · отключён', 'USB-C · disconnected'));
  }
  function captureObBaseline(l) {
    return {
      lx: num(l.lx, 128), ly: num(l.ly, 128), rx: num(l.rx, 128), ry: num(l.ry, 128),
      l2: num(l.l2, 0), r2: num(l.r2, 0),
      pressed: Array.isArray(l.pressed) ? l.pressed.slice() : [],
      touch: (l.touch || []).map(function (t) { return { active: !!(t && t.active), x: num(t && t.x, 0), y: num(t && t.y, 0) }; }),
    };
  }
  function detectObResponse(l, b) {
    if (!l || !b) return '';
    const pressed = Array.isArray(l.pressed) ? l.pressed : [];
    const baseSet = {};
    (b.pressed || []).forEach(function (x) { baseSet[x] = true; });
    const fresh = pressed.filter(function (x) { return !baseSet[x]; });
    if (fresh.length) return fresh.slice(0, 3).map(function (x) { return obT(sourceLabel(x)); }).join(' · ');
    if (Math.abs(num(l.lx, 128) - b.lx) >= 28 || Math.abs(num(l.ly, 128) - b.ly) >= 28) return obT('Левый стик', 'Left stick');
    if (Math.abs(num(l.rx, 128) - b.rx) >= 28 || Math.abs(num(l.ry, 128) - b.ry) >= 28) return obT('Правый стик', 'Right stick');
    if (Math.abs(num(l.l2, 0) - b.l2) >= 36) return 'L2 · ' + Math.round(num(l.l2, 0) / 255 * 100) + '%';
    if (Math.abs(num(l.r2, 0) - b.r2) >= 36) return 'R2 · ' + Math.round(num(l.r2, 0) / 255 * 100) + '%';
    const ta = (l.touch && l.touch[0]) || { active: false, x: 0, y: 0 };
    const ba = (b.touch && b.touch[0]) || { active: false, x: 0, y: 0 };
    if (!!ta.active !== !!ba.active) return obT('Тачпад', 'Touchpad');
    if (ta.active && (Math.abs(num(ta.x, 0) - ba.x) > 180 || Math.abs(num(ta.y, 0) - ba.y) > 110)) return obT('Тачпад', 'Touchpad');
    return '';
  }
  function onboardingOnLive() {
    if (!ob.probeDone) {
      if (isLinkReady()) finishOnboardingProbe();
      return;
    }
    if (!ob.active) return;
    const d = state.display || {};
    if (d.anti_cheat && d.anti_cheat.passive) {
      cancelLinkFlow();
      clearHudTimers();
      const hud = $('#hud-layer');
      if (hud) hud.classList.remove('is-booting', 'is-shutting', 'is-idle', 'is-done', 'is-reduced');
      clearFlipClasses();
      ensureAppSurface();
      return;
    }
    if (ob.step !== 2) return;
    const online = isLinkReady();
    if (!online) {
      if (ob.online) {
        ob.online = false;
        ob.baseline = null;
        renderOnboarding();
      }
      return;
    }
    if (!ob.online) {
      ob.online = true;
      ob.baseline = null;
      renderOnboarding();
    }
    if (ob.flipping) return;
    // Only count input while the tab/window actually has focus; otherwise the
    // button press went to some other app. A fresh baseline is captured when
    // focus returns, so hidden/unfocused input can never complete the step.
    if (!document.hasFocus()) {
      ob.baseline = null;
      return;
    }
    if (!ob.baseline) {
      ob.baseline = captureObBaseline(state.live);
      return;
    }
    if (!ob.responded) {
      const ev = detectObResponse(state.live, ob.baseline);
      if (ev) {
        ob.responded = true;
        ob.responseSummary = ev;
        renderOnboarding();
        obAnnounce(obT('Отклик есть. Всё работает. Можно открыть настройки.', 'Response received. Everything works. You can open settings.'));
      }
    }
  }
  // Step 1 has no manual "check connection" action anymore: the live watcher
  // detects the controller on its own. Only Step 2's primary finishes onboarding.
  function onObPrimaryClick() {
    if (!ob.active) return;
    if (ob.step === 2 && ob.online && ob.responded && !ob.flipping) finishOnboarding();
  }
  function onObSecondaryClick() {
    if (!ob.active) return;
    if (ob.step === 1) bypassOnboarding();
  }

  function clearHudTimers() {
    clearTimeout(state.hudTimer); state.hudTimer = null;
    clearTimeout(state.hudTimer2); state.hudTimer2 = null;
  }
  function cancelLinkFlow() {
    clearTimeout(ob.linkTimer); ob.linkTimer = null;
    clearTimeout(ob.flipTimer); ob.flipTimer = null;
    clearTimeout(ob.flipTimer2); ob.flipTimer2 = null;
    cancelObKindWait();
    ob.flipping = false;
  }
  function hideHudNow() {
    clearHudTimers();
    const hud = $('#hud-layer');
    if (hud) hud.classList.remove('is-booting', 'is-idle', 'is-done', 'is-reduced', 'is-shutting');
  }
  function setHudTransport(transport) {
    const tl = $('#hud-layer .hud-tag-tl');
    if (tl) tl.innerHTML = transport === 'bt' ? 'BLUETOOTH <b>//</b> LINK' : 'USB-C <b>//</b> LINK';
  }
  function startHudBoot(transport) {
    const hud = $('#hud-layer');
    if (!hud) return;
    clearHudTimers();
    setHudTransport(transport);
    hud.classList.remove('is-booting', 'is-idle', 'is-done', 'is-reduced', 'is-shutting');
    void hud.offsetWidth;
    hud.classList.add('is-booting');
    state.hudTimer = setTimeout(function () {
      state.hudTimer = null;
      if (document.visibilityState !== 'visible' || !document.hasFocus()) { hideHudNow(); return; }
      hud.classList.remove('is-booting');
      hud.classList.add('is-idle');
      state.hudTimer2 = setTimeout(function () {
        state.hudTimer2 = null;
        hud.classList.remove('is-idle');
        hud.classList.add('is-done');
      }, HUD_IDLE_MS);
    }, HUD_BOOT_MS);
  }
  function startHudShutdown(transport) {
    const hud = $('#hud-layer');
    if (!hud) return;
    clearHudTimers();
    setHudTransport(transport);
    hud.classList.remove('is-booting', 'is-idle', 'is-done', 'is-reduced', 'is-shutting');
    void hud.offsetWidth;
    hud.classList.add('is-shutting');
    state.hudTimer = setTimeout(function () {
      state.hudTimer = null;
      hud.classList.remove('is-shutting');
    }, HUD_SHUTDOWN_MS + 40);
  }

  function applyLinkDestination(dest, transport) {
    if (dest === 'app') {
      ensureAppSurface();
    } else {
      showVerifyStep2(transport, { instant: false });
    }
  }

  // Flip-over at 50% of the HUD boot: flip the current surface out, switch
  // step 1 -> step 2 (or step 1 -> app for a returning user), flip back in.
  function flipToLinkDestination(dest, transport) {
    if (!ob.probeDone) return;
    if (document.visibilityState !== 'visible' || !document.hasFocus() || prefersReducedMotion()) {
      clearFlipClasses();
      hideHudNow();
      applyLinkDestination(dest, transport);
      return;
    }
    const srcEl = ob.active ? $('#onboarding') : $('#app');
    if (srcEl) {
      srcEl.classList.remove('is-flip-in', 'is-flip-back-in', 'is-flip-back-out', 'is-link-out');
      void srcEl.offsetWidth;
      srcEl.classList.add('is-flip-out');
    }
    ob.flipping = true;
    ob.flipTimer = setTimeout(function () {
      ob.flipTimer = null;
      if (srcEl) srcEl.classList.remove('is-flip-out');
      applyLinkDestination(dest, transport);
      const tgtEl = ob.active ? $('#onboarding') : $('#app');
      if (tgtEl) {
        tgtEl.classList.remove('is-flip-out');
        void tgtEl.offsetWidth;
        tgtEl.classList.add('is-flip-in');
        ob.flipTimer2 = setTimeout(function () {
          ob.flipTimer2 = null;
          if (tgtEl) tgtEl.classList.remove('is-flip-in');
          ob.flipping = false;
          positionObAurora();
        }, FLIP_IN_MS + 80);
      } else {
        ob.flipping = false;
      }
    }, FLIP_OUT_MS);
  }

  // Real link established (USB full report or Bluetooth report with state).
  // Iron-Man HUD boot stays as perimeter addition; step 1 runs Apple reveal in parallel; at 50% or 1.5s it flips to the
  // verify step (first run) or back to the main UI (onboarding already done).
  function onLinkEstablished(transport) {
    cancelLinkFlow();
    clearFlipClasses();
    clearTimeout(ob.reverseTimer); ob.reverseTimer = null;
    ob.bypassed = false;
    const dest = onboardingFinished() ? 'app' : 'verify';
    const animate = document.visibilityState === 'visible' && document.hasFocus() && !prefersReducedMotion();
    if (!animate) {
      hideHudNow();
      applyLinkDestination(dest, transport);
      return;
    }
    startHudBoot(transport);
    if (dest === 'verify') {
      // Wait for the confirmed controller kind before the reveal (gamepad ON ->
      // program confirms the model -> motion effect -> flip to Step 2).
      startObRevealWhenConfirmed(transport);
      return;
    }
    ob.linkTimer = setTimeout(function () {
      ob.linkTimer = null;
      flipToLinkDestination(dest, transport);
    }, HUD_BOOT_MS / 2);
  }

  function transitionToStep1(animate) {
    cancelLinkFlow();
    ob.bypassed = false;
    if (ob.active && ob.step === 1) return;
    if (!animate) {
      clearFlipClasses();
      showConnectStep1({ instant: true, noFocus: true });
      return;
    }
    if (ob.active && ob.step === 2) {
      const box = $('#onboarding');
      if (box) {
        box.classList.remove('is-flip-in', 'is-flip-back-in');
        void box.offsetWidth;
        box.classList.add('is-flip-back-out');
      }
      ob.flipTimer = setTimeout(function () {
        ob.flipTimer = null;
        showConnectStep1({ instant: false, reverse: true, noFocus: true });
      }, FLIP_BACK_OUT_MS);
    } else if (!ob.active) {
      const app = $('#app');
      if (app) {
        app.classList.remove('is-flip-in', 'is-flip-out', 'is-flip-back-in');
        void app.offsetWidth;
        app.classList.add('is-flip-back-out');
      }
      ob.flipTimer = setTimeout(function () {
        ob.flipTimer = null;
        showConnectStep1({ instant: false, reverse: true, noFocus: true });
      }, FLIP_BACK_OUT_MS);
    }
  }

  // Link lost: save the latest settings snapshot right away, play the reversed
  // power-down of the HUD, and at 50% of it return to step 1 through a literal
  // reverse flip-over (the opposite rotation direction of the boot flip).
  function onLinkLost(transport) {
    const obWasAnimating = !!(ob.kindTimer || ob.revealing);
    cancelLinkFlow();
    clearFlipClasses();
    // "Save the last settings snapshot": push pending edits via PUT and then
    // ask the service to flush the config to disk immediately (no debounce).
    try {
      flushSaveNow().then(function () {
        if (!state.sessionExpired) return api('/api/save/flush', { method: 'POST' });
      }).catch(function () { /* save errors are already surfaced by the save loop */ });
    } catch (_) { /* ignore */ }
    const alreadyStep1 = ob.active && ob.step === 1;
    const animate = document.visibilityState === 'visible' && document.hasFocus() && !prefersReducedMotion();
    if (alreadyStep1) {
      // Link dropped mid-reveal / while waiting for the confirmed kind: rewind
      // to the dark Step 1 scene and show the hint again.
      if (obWasAnimating) {
        cancelObReveal(true);
        ob.hintWarn = false;
        renderOnboarding();
        startObHintTimer();
      }
      if (animate) startHudShutdown(transport); else hideHudNow();
      return;
    }
    if (!animate) {
      hideHudNow();
      transitionToStep1(false);
      return;
    }
    startHudShutdown(transport);
    ob.linkTimer = setTimeout(function () {
      ob.linkTimer = null;
      transitionToStep1(true);
    }, HUD_SHUTDOWN_MS / 2);
  }

  // Used after visibility/focus resume or stream reconnect: reflect the current
  // link state without replaying a missed animation.
  function applyLinkDestinationSilent(ready, transport) {
    if (ready) {
      if (ob.bypassed) { ob.bypassed = false; return; }
      if (ob.active) {
        if (ob.step === 1) applyLinkDestination(onboardingFinished() ? 'app' : 'verify', transport);
        else if (ob.step === 2) { ob.via = transport === 'bt' ? 'bt' : 'usb'; renderOnboarding(); }
      } else if (!onboardingFinished()) {
        showVerifyStep2(transport, { instant: true });
      }
    } else {
      if (ob.bypassed) return;
      if (ob.active && ob.step === 1) return;
      showConnectStep1({ instant: true, noFocus: true });
    }
  }

  function handleLiveTransitions() {
    const ready = isLinkReady();
    const tr = linkTransport();
    if (ready) state._lastTransport = tr;
    if (!ob.probeDone) { state._prevLinkReady = ready; return; }
    const passive = !!(state.display && state.display.anti_cheat && state.display.anti_cheat.passive);
    if (state._skipHudOnce) {
      state._skipHudOnce = false;
      state._prevLinkReady = ready;
      if (passive) {
        cancelLinkFlow();
        clearFlipClasses();
        hideHudNow();
        if (ob.active) ensureAppSurface();
        return;
      }
      if (!ob.flipping && !(ob.revealing && ready)) applyLinkDestinationSilent(ready, tr);
      return;
    }
    const prev = !!state._prevLinkReady;
    state._prevLinkReady = ready;
    if (passive) {
      cancelLinkFlow();
      clearFlipClasses();
      hideHudNow();
      if (ob.active) ensureAppSurface();
      return;
    }
    if (!prev && ready) onLinkEstablished(tr);
    else if (prev && !ready) onLinkLost(state._lastTransport || 'usb');
    else if (ready) {
      if (ob.kindTimer) maybeCompleteObKindConfirm(tr);
      if (ob.revealing) syncObRevealKind();
    }
  }

  /// Called on blur/hide: cancel any in-flight animation immediately (no sound
  /// or motion outside the focused tab), reflect the actual link state without
  /// animation, and let the next live frame resync silently.
  function settleLinkVisuals() {
    if (ob.revealing && isLinkReady()) return;
    cancelLinkFlow();
    clearFlipClasses();
    hideHudNow();
    if (ob.probeDone && !state.sessionExpired) {
      state._skipHudOnce = true;
      applyLinkDestinationSilent(isLinkReady(), linkTransport());
    }
  }

  /* ---------------------------------------------------------------------- *
   *  Config adoption / bootstrap
   * ---------------------------------------------------------------------- */
  function isEditingProfileEditor() {
    const host = $('#profile-editor');
    const ae = document.activeElement;
    return !!(host && ae && host.contains(ae) && /^(INPUT|SELECT|TEXTAREA)$/.test(ae.tagName));
  }
  function isEditingOverlay() {
    const host = $('#screen-overlay');
    const ae = document.activeElement;
    if (!host || !ae || !host.contains(ae)) return false;
    if (ae.tagName === 'TEXTAREA') return true;
    if (ae.tagName === 'INPUT') return ['text', 'number', 'search', 'url', 'tel', 'email', 'password'].indexOf(ae.type) >= 0;
    return false;
  }
  function isEditingSystemText() {
    const host = $('#screen-system');
    const ae = document.activeElement;
    return !!(host && ae && host.contains(ae) && /^(INPUT|SELECT|TEXTAREA)$/.test(ae.tagName));
  }

  function syncRanges(root) {
    $$('input[type="range"]', root || document).forEach(function (el) {
      const min = num(el.min, 0), max = num(el.max, 100), v = num(el.value, min);
      const pct = max > min ? ((v - min) / (max - min)) * 100 : 0;
      el.style.setProperty('--fill', clamp(pct, 0, 100).toFixed(1) + '%');
    });
  }

  function updateInspectorIfSafe() {
    if (state.screen !== 'gamepad') return;
    if (state.keyCapture) return;
    const insp = $('#inspector');
    const ae = document.activeElement;
    if (insp && ae && insp.contains(ae) && ae !== document.body && /^(INPUT|SELECT|TEXTAREA|BUTTON)$/.test(ae.tagName)) {
      state.inspectorPending = true;
      return;
    }
    state.inspectorPending = false;
    renderInspector();
  }

  function onServerConfigAdopted() {
    clearTimeout(state.saveTimer); state.saveTimer = null;
    applyUiMode();
    applyUiVariant();
    applyUiLang();
    ensureScreenAllowed();
    applyTheme();
    applyPadShape();
    updateHeader();
    updateOverlayPreview();
    if (state.screen === 'simple') { renderSimpleScreen(); }
    if (state.screen === 'overlay' && !isEditingOverlay()) syncOverlayControls();
    updateGamepadHeader();
    renderPadTags();
    renderPadExtra();
    updateInspectorIfSafe();
    renderRecMini();
    if (state.screen === 'profiles') {
      renderProfilesList();
      if (!isEditingProfileEditor()) { state.editorPending = false; renderProfileEditor(); } else { state.editorPending = true; }
    }
    if (state.screen === 'system') {
      // Own save (origin "save"): the controls already show the user's choice.
      // Rebuilding the whole screen here used to drop focus from selects and
      // replace the clock/colour inputs right after every change; only the
      // dynamic status blocks need a refresh. External config changes still
      // re-render the form.
      if (opts && opts.origin === 'save') updateSystemDynamicDom();
      else if (!isEditingSystemText()) renderSystemScreen();
      else updateSystemDynamicDom();
    }
    refreshDriverCard();
  }

  function adoptExternalConfig(cfg, saveInfo) {
    if (!cfg) return;
    clearTimeout(state.saveTimer); state.saveTimer = null;
    state.config = cfg;
    state.lastSyncedJSON = JSON.stringify(cfg);
    state.editSeq++;
    state.ackedSeq = state.editSeq;
    state.saveError = null; state.saveErrorSeq = -1;
    if (saveInfo && Object.keys(saveInfo).length) state.save = mergeSave(state.save, saveInfo);
    onServerConfigAdopted({ origin: 'external' });
    updateSavePill();
  }

  function refreshUiFromState() {
    applyUiMode();
    applyUiVariant();
    applyUiLang();
    ensureScreenAllowed();
    applyTheme();
    applyPadShape(false);
    updateHeader();
    if (state.screen === 'simple') {
      renderSimpleScreen();
    } else if (state.screen === 'gamepad') {
      updateGamepadHeader(); renderPadTags(); renderPadExtra(); updateInspectorIfSafe(); renderRecMini();
    } else if (state.screen === 'profiles') {
      renderProfilesList();
      if (!isEditingProfileEditor()) { state.editorPending = false; renderProfileEditor(); } else { state.editorPending = true; }
    } else if (state.screen === 'recommendations') {
      renderRecList();
    } else if (state.screen === 'overlay') {
      if (!isEditingOverlay()) syncOverlayControls(); else updateOverlayPreview();
    } else if (state.screen === 'system') {
      if (!isEditingSystemText()) renderSystemScreen(); else updateSystemDynamicDom();
    } else if (state.screen === 'logs') {
      renderLogs();
    }
    syncDisplayUi(true);
    updateLiveDom();
    updateBackendUi();
  }

  function applyBootstrap(data, opts) {
    opts = opts || {};
    const initial = !!opts.initial;
    if (!data || typeof data !== 'object') return;
    const hasPending = state.editSeq !== state.ackedSeq || state.saving || !!state.saveTimer || !!state.saveError;
    if (data.version) state.version = String(data.version);
    if (data.version_label) state.versionLabel = String(data.version_label);
    mergeCatalog(data.catalog);

    if (data.config && (initial || !hasPending || !state.config)) {
      state.config = data.config;
      state.lastSyncedJSON = JSON.stringify(data.config);
      state.editSeq = 0; state.ackedSeq = 0;
      state.saveError = null; state.saveErrorSeq = -1;
      if (data.display && typeof data.display.cfg_seq === 'number') state._cfgSeq = data.display.cfg_seq;
    }
    if (data.save) {
      if (initial || !hasPending) state.save = normalizeSave(data.save, state.save);
      else state.save = mergeSave(state.save, { path: data.save.path, default_path: data.save.default_path });
    }
    if (data.autostart && typeof data.autostart === 'object') {
      state.autostart = Object.assign({ enabled: false, tray: true, command: '' }, data.autostart);
    }
    if (Array.isArray(data.extensions)) {
      state.extensions = data.extensions;
      state._extSig = JSON.stringify(data.extensions);
      state._extBodySig = '';
    }
    const upd = data.updates || (data.display && data.display.updates);
    if (upd && typeof upd === 'object') {
      state.updates = upd;
      state._updSig = JSON.stringify(upd);
    }
    if (data.battery_health && typeof data.battery_health === 'object') {
      state.batteryHealth = data.battery_health;
      state._battSig = JSON.stringify(data.battery_health);
      loadBatteryHistory(false);
    }
    if (data.license && typeof data.license === 'object') {
      state.license = data.license;
    }
    if (data.locator && typeof data.locator === 'object') {
      state.locator = data.locator;
    }
    if (data.wallpaper && typeof data.wallpaper === 'object') {
      state.wallpaper = data.wallpaper;
    }
    if (data.display) state.display = data.display;
    state.recommendations = Array.isArray(data.recommendations) ? data.recommendations : [];
    state._recSig = JSON.stringify(state.recommendations);
    if (Array.isArray(data.logs)) {
      state.logs = data.logs;
      state._logsSig = JSON.stringify(data.logs);
    }
    state.booted = true;
    state.bootError = null;
    if (typeof syncPadModeUi === 'function') syncPadModeUi();
    updateDaypart();
    refreshLocatorDom();
    applyEffectsSettings();
    refreshSteamWallpaper(false);
    refreshCustomWallpaper(false);

    if (initial) {
      if (!state.selectedProfileId) {
        state.selectedProfileId = (state.display && state.display.active_profile) || (profiles()[0] && profiles()[0].id) || null;
      }
      state.relocatePath = (state.save && state.save.path) || '';
    }
    ensureSelectedProfile();
    state._gpSelSig = '';
    state._liveSig = '';
    state._bannerSig = '';
    state._doomSig = '';
    state._pressedSig = '';
    state._activeId = undefined;
    state._activeManual = undefined;
    state._activeProfileSig = '';
    state._profActiveSig = '';

    if (initial) {
      applyUiMode();
      applyUiVariant({ silent: true });
      applyUiLang();
      applyTheme();
      updateHeader();
      updateBackendUi();
    } else {
      refreshUiFromState();
    }
  }

  async function loadBootstrap(opts) {
    opts = opts || {};
    const data = await api('/api/bootstrap');
    applyBootstrap(data, { initial: !opts.refresh });
    return data;
  }

  function ensureSelectedProfile() {
    const list = profiles();
    if (!list.length) { state.selectedProfileId = null; return; }
    if (!state.selectedProfileId || !list.some(function (p) { return p.id === state.selectedProfileId; })) {
      const d = state.display || {};
      const found = list.find(function (p) { return p.id === d.active_profile; });
      state.selectedProfileId = (found || list[0]).id;
    }
  }

  /* ---------------------------------------------------------------------- *
   *  UI modes (Simple / Advanced) + optional mouse driver status
   * ---------------------------------------------------------------------- */
  function appCfgMut() {
    if (!state.config) return {};
    if (!state.config.app || typeof state.config.app !== 'object') state.config.app = {};
    return state.config.app;
  }
  function uiMode() {
    return (state.config && state.config.app && state.config.app.ui_mode === 'simple') ? 'simple' : 'advanced';
  }
  function applyUiMode() {
    const mode = uiMode();
    if (document.documentElement.dataset.uiMode !== mode) document.documentElement.dataset.uiMode = mode;
    $$('#ui-mode-switch [data-ui-mode]').forEach(function (b) {
      const on = b.dataset.uiMode === mode;
      b.classList.toggle('is-active', on);
      b.setAttribute('aria-pressed', on ? 'true' : 'false');
    });
  }
  function uiVariant() {
    return (state.config && state.config.app && state.config.app.ui_variant === 'playstation') ? 'playstation' : 'classic';
  }
  function syncVariantControls() {
    const v = uiVariant();
    $$('[data-shell-variant]').forEach(function (b) {
      const on = b.dataset.shellVariant === v;
      b.classList.toggle('is-active', on);
      b.setAttribute('aria-pressed', on ? 'true' : 'false');
    });
    const sel = $('#simple-ui-variant');
    if (sel) sel.value = v;
  }
  function applyUiVariant(opts) {
    opts = opts || {};
    const v = uiVariant();
    const prev = (document.body && document.body.getAttribute('data-ui-variant')) || 'classic';
    if (document.body && document.body.getAttribute('data-ui-variant') !== v) {
      document.body.setAttribute('data-ui-variant', v);
    }
    try { localStorage.setItem('dsm-ui-variant', v); } catch (_) { /* ignore */ }
    syncVariantControls();
    if (window.PSShell && typeof window.PSShell.setVariant === 'function') window.PSShell.setVariant(v);
    if (opts.silent || !state.booted) return;
    if (prev !== v) {
      if (window.PSShell && typeof window.PSShell.onVariantSwitch === 'function') window.PSShell.onVariantSwitch(v);
      if (v === 'classic') ensureScreenAllowed();
      if (state.screen === 'simple') renderSimpleScreen();
      else if (state.screen === 'system') syncVariantControls();
      if (v === 'playstation') startShellBootIfNeeded();
    }
  }
  function setUiVariant(next) {
    if (!state.config || state.sessionExpired) return;
    const v = next === 'playstation' ? 'playstation' : 'classic';
    const a = appCfgMut();
    if (a.ui_variant === v) { applyUiVariant(); return; }
    a.ui_variant = v;
    applyUiVariant();
    scheduleSave();
  }
  function startShellBootIfNeeded() {
    if (state._psBootStarted) return;
    if (uiVariant() !== 'playstation' || !state.booted) return;
    if (ob.active || document.body.classList.contains('is-onboarding')) return;
    state._psBootStarted = true;
    if (window.PSShell && typeof window.PSShell.onBootReady === 'function') window.PSShell.onBootReady(null, {});
  }
  function uiLang() {
    return (state.config && state.config.app && state.config.app.ui_lang === 'en') ? 'en' : 'ru';
  }
  function applyUiLang() {
    const lang = uiLang();
    // Idempotent: never rewrite <html lang> or re-run the whole-document
    // translator when the language did not change. A redundant lang-attribute
    // write can wake up browser page-translation / accessibility tooling and
    // make the interface look like it switches RU<->EN on its own.
    const root = document.documentElement;
    if (root.lang !== lang) root.lang = lang;
    $$('#hdr-lang-seg [data-lang]').forEach(function (b) {
      const on = b.dataset.lang === lang;
      b.classList.toggle('is-active', on);
      b.setAttribute('aria-pressed', on ? 'true' : 'false');
    });
    if (window.DSM_I18N && window.DSM_I18N.getLang() !== lang) window.DSM_I18N.setLang(lang);
    if (window.PSShell && typeof window.PSShell.onLangChange === 'function') { try { window.PSShell.onLangChange(); } catch (_) {} }
    applyClockPalette();
    if (typeof renderDaypartChip === 'function') { try { renderDaypartChip(); } catch (_) {} }
    if (typeof updateCustomWallpaperDom === 'function') updateCustomWallpaperDom();
    if (typeof syncPadModeUi === 'function') syncPadModeUi();
    if (state.booted && state.screen === 'gamepad' && typeof renderInspector === 'function') { try { renderInspector(); } catch (_) {} }
    if (state.booted && state.screen === 'electronika' && window.Electronika && typeof window.Electronika.refreshUi === 'function') { try { window.Electronika.refreshUi(); } catch (_) {} }
    if (state.booted && state.screen === 'about') { const an = document.querySelector('#about-unlock-note'); if (an && !an.hidden) { try { showAboutUnlockNotice(); } catch (_) {} } }
    if (ob.active && typeof renderOnboarding === 'function') renderOnboarding();
    const obLive = $('#ob-live-status');
    if (obLive && ob.active) {
      obLive.textContent = ob.step === 2
        ? (uiLang() === 'en' ? 'Step 2 of 2. Input check.' : 'Шаг 2 из 2. Проверка отклика.')
        : (uiLang() === 'en' ? 'Step 1 of 2. Connect a gamepad.' : 'Шаг 1 из 2. Подключение геймпада.');
    }
    updateClock(true);
  }
  function ensureScreenAllowed() {
    if (uiVariant() === 'playstation') return;
    const mode = uiMode();
    if (mode === 'simple' && state.screen !== 'simple') {
      state.advScreen = state.screen || 'gamepad';
      go('simple', { keepScroll: true });
    } else if (mode === 'advanced' && state.screen === 'simple') {
      let dest = state.advScreen || 'gamepad';
      if (dest === 'simple' || !SCREENS[dest]) dest = 'gamepad';
      go(dest, { keepScroll: true });
    }
  }
  function announceMode(mode) {
    setText($('#mode-live'), mode === 'simple' ? 'Включён простой режим' : 'Включён продвинутый режим');
  }
  function backendReasonLabel(reason) {
    const map = {
      active: 'драйвер активен',
      driver_disabled: 'драйвер отключён в настройках',
      driver_not_installed: 'драйвер не установлен',
      driver_error: 'ошибка драйвера',
      anticheat: 'обнаружен античит',
      anticheat_scan: 'сканер античитов недоступен',
      guard: 'guard Windows (UAC/UIPI)',
      mode: 'режим не использует мышь',
      dry_run: 'проверка dry-run',
      starting: 'запуск…',
    };
    return map[reason] || String(reason || '—');
  }
  function driverStatusInfo(d) {
    d = d || {};
    const ib = d.input_backend || 'sendinput';
    const reason = d.input_backend_reason || 'starting';
    const md = d.mouse_driver || {};
    const ac = d.anti_cheat || {};
    const detected = Array.isArray(ac.detected) ? ac.detected.filter(Boolean) : [];
    const acActive = !!ac.active || detected.length > 0;
    const names = detected.join(', ');
    if (d.dry_run) {
      return { cls: 'neutral', title: 'Проверка (dry-run)', text: 'Ввод не отправляется в Windows — драйвер и SendInput не используются.' };
    }
    if (acActive && (ac.passive || d.mode === 'passive')) {
      return {
        cls: 'warn', title: 'Пассивный режим — обнаружен античит',
        text: (names ? 'Обнаружено: ' + names + '. ' : '') + 'Ввод приостановлен, драйвер мыши не используется. Режим отключится сам после завершения античита; обхода нет.',
      };
    }
    if (acActive) {
      return {
        cls: 'warn', title: 'Античит' + (names ? ': ' + names : '') + ' — работает SendInput',
        text: 'Драйвер мыши отключён автоматически; управление продолжает работать через обычный SendInput.',
      };
    }
    if (ib === 'driver') {
      return {
        cls: 'ok', title: md.mock ? 'Мышь работает через драйвер (QA-симуляция)' : 'Мышь работает через виртуальный HID-драйвер',
        text: 'Драйвер UMDF 2 + VHF активен' + (md.version ? ' (ABI ' + md.version + ')' : '') + '. При сбое драйвера или запуске античита ввод сам переключится на SendInput.',
      };
    }
    if (md.state === 'disabled') return { cls: 'neutral', title: 'Драйвер мыши отключён в настройках — используется SendInput', text: 'Это необязательно: всё работает через SendInput. Включить можно в «Настройки → Ввод → Драйвер мыши и безопасность» продвинутого режима.' };
    if (md.state === 'error') return { cls: 'danger', title: 'Ошибка драйвера мыши — используется SendInput', text: (md.error || 'Драйвер не ответил.') + ' Ввод продолжает работать через SendInput; драйвер будет перепроверен автоматически.' };
    if (md.state === 'ready') return { cls: 'neutral', title: 'Драйвер готов, но сейчас не используется', text: 'Причина: ' + backendReasonLabel(reason) + '. Ввод идёт через SendInput.' };
    if (md.state === 'not_installed' || reason === 'driver_not_installed') {
      return { cls: 'neutral', title: 'Драйвер мыши не установлен — используется SendInput', text: 'Это нормально: всё работает через стандартный SendInput. Драйвер необязателен и устанавливается отдельно; без него программа полностью работоспособна.' };
    }
    if (reason === 'guard') return { cls: 'neutral', title: 'Используется SendInput (активен guard Windows)', text: 'Повышенное окно или защищённый рабочий стол: драйвер мыши временно не используется.' };
    if (reason === 'mode') return { cls: 'neutral', title: 'Используется SendInput', text: 'Текущий режим (' + modeLabel(d.mode || 'normal') + ') не использует мышь.' };
    if (reason === 'anticheat_scan') return { cls: 'warn', title: 'Не удалось проверить античиты — используется SendInput', text: 'Драйвер мыши отключён до успешного сканирования процессов, служб и драйверов.' };
    return { cls: 'neutral', title: 'Используется SendInput', text: 'Причина: ' + backendReasonLabel(reason) + '.' };
  }
  function driverCardBodyHtml(info) {
    const d = state.display || {};
    const md = d.mouse_driver || {};
    const ac = d.anti_cheat || {};
    const app = (state.config && state.config.app) || {};
    const pref = app.mouse_driver !== false;
    const gpPref = app.legacy_gamepad !== false;
    const gpSupported = !!md.gamepad_supported || (md.version && Number(md.version) >= 2);
    const gpFfbSupported = !!(md.version && Number(md.version) >= 3);
    const gpMode = app.legacy_gamepad_emulation === 'generic' ? 'generic' : 'rumblepad2';
    const gpSends = Number(md.gamepad_sends || 0);
    const gpText = !gpPref ? 'выключен' : (!gpSupported ? 'нужен драйвер 1.1+ (ABI 2)' : (gpSends > 0 ? ('активен · ' + (gpMode === 'rumblepad2' && gpFfbSupported ? 'RumblePad 2 · ' : '') + 'отчётов ' + gpSends) : 'готов'));
    const action = app.anticheat_action === 'sendinput' ? 'sendinput' : 'passive';
    const detected = Array.isArray(ac.detected) ? ac.detected.filter(Boolean) : [];
    const stateText = ({ active: 'активен', ready: 'готов', not_installed: 'не установлен', error: 'ошибка', disabled: 'отключён в настройках', unknown: 'проверка…' })[md.state] || md.state || '—';
    const acText = (ac.active || detected.length)
      ? ((detected.length ? detected.join(', ') : 'обнаружен') + (ac.passive ? ' · пауза ввода' : ' · работает SendInput'))
      : (ac.scan_ok === false ? 'сканер недоступен — драйвер отключён' : 'не обнаружен');
    const drvMod = (updatesData().modules || []).find(function (m) { return m.id === 'hid-driver'; }) || {};
    const pkgText = drvMod.installed_version ? ' · пакет v' + String(drvMod.installed_version) : '';
    return '<div class="driver-card-body" data-state="' + escAttr(info.cls) + '">' +
      '<div class="driver-status"><span class="status-dot" aria-hidden="true"></span><div><b>' + esc(info.title) + '</b><p>' + esc(info.text) + '</p></div></div>' +
      '<details class="driver-explain driver-explain-fold"><summary>Что это и зачем</summary><div class="driver-explain-grid">' +
        '<div><b>Что это</b><span>Отдельное виртуальное HID-устройство мыши. Драйвер UMDF 2 + VHF работает в пользовательском режиме (WUDFHost), без сторонних kernel-драйверов и без хуков.</span></div>' +
        '<div><b>Зачем</b><span>Игры и приложения с Raw Input видят относительные перемещения, кнопки и колесо как от физической мыши. Клавиатура и колесо с модификатором всегда идут через SendInput.</span></div>' +
        '<div><b>Безопасность</b><span>Не обходит античиты и не используется при обнаружении античита. Доступ к устройству ограничен системой и интерактивными пользователями (как и SendInput, драйвер доступен приложениям вашей учётной записи). При сбое драйвера программа сама переключается на SendInput и продолжает работать.</span></div>' +
      '</div></details>' +
      '<div class="stat-grid driver-stats">' +
        '<div class="stat"><span class="stat-label">Драйвер</span><span class="stat-val">' + esc(stateText) + (md.version ? ' · ABI ' + esc(String(md.version)) : '') + esc(pkgText) + (md.mock ? ' · QA-симуляция' : '') + '</span></div>' +
        '<div class="stat"><span class="stat-label">Виртуальный геймпад</span><span class="stat-val">' + esc(gpText) + '</span></div>' +
        '<div class="stat"><span class="stat-label">Античит</span><span class="stat-val">' + esc(acText) + '</span></div>' +
      '</div>' +
      '<label class="switch-row"><span class="switch"><input type="checkbox" id="sys-mouse-driver"' + (pref ? ' checked' : '') + '><span class="switch-track"></span></span>' +
        '<span class="switch-copy"><b>Использовать драйвер мыши (если установлен)</b><small>Курсор, кнопки и колесо идут через виртуальный HID-драйвер DSM; без драйвера, при его сбое, в guard-режиме и при античите автоматически используется SendInput. Клавиатура и колесо с модификатором всегда идут через SendInput.</small></span></label>' +
      '<label class="switch-row"><span class="switch"><input type="checkbox" id="sys-legacy-gamepad"' + (gpPref ? ' checked' : '') + '><span class="switch-track"></span></span>' +
        '<span class="switch-copy"><b>Виртуальный геймпад для старых игр (DirectInput / joyGetPosEx)</b><small>Драйвер 1.1+ (ABI 2) показывает HID-геймпад, а драйвер 1.2+ (ABI 3) умеет эмулировать Logitech RumblePad 2 (VID 046D / PID C218, 12 кнопок, 4 оси, крестовина, Force Feedback) — старые игры видят привычный геймпад и могут вибрировать через моторы DualSense. Драйвер открывается даже при выключенном драйвере мыши; настройка безопасно игнорируется на драйвере мыши 1.0 (ABI 1). Если современная игра видит два контроллера — выключите.</small></span></label>' +
      '<label class="field driver-gp-mode"><span class="simple-label">Режим эмуляции геймпада</span><select id="sys-legacy-gamepad-emulation" class="select">' +
        '<option value="rumblepad2"' + (gpMode === 'rumblepad2' ? ' selected' : '') + '>Logitech RumblePad 2 (FFB, для старых игр)</option>' +
        '<option value="generic"' + (gpMode === 'generic' ? ' selected' : '') + '>Универсальный HID (6 осей, 16 кнопок)</option>' +
      '</select><small class="hint">' + (gpFfbSupported ? 'ABI 3: Force Feedback от игры (DirectInput) передаётся на моторы физического геймпада; RumblePad 2 — рекомендуемый режим для старых игр.' : 'Режим RumblePad 2 и вибрация требуют драйвер 1.2+ (ABI 3); на драйвере 1.1 используется универсальный HID (6 осей, 16 кнопок).') + '</small></label>' +
      '<div class="driver-policy"><span class="simple-label">Если обнаружен античит</span><div class="seg" role="group" aria-label="Политика при античите">' +
        '<button type="button" class="seg-btn' + (action === 'passive' ? ' is-active' : '') + '" data-ac-action="passive" aria-pressed="' + (action === 'passive' ? 'true' : 'false') + '" title="Как раньше: ввод полностью приостанавливается">Пауза ввода (по умолчанию)</button>' +
        '<button type="button" class="seg-btn' + (action === 'sendinput' ? ' is-active' : '') + '" data-ac-action="sendinput" aria-pressed="' + (action === 'sendinput' ? 'true' : 'false') + '" title="Драйвер отключается, обычная работа продолжается через SendInput">Работать через SendInput</button>' +
      '</div></div>' +
      (md.error ? '<div class="field-error" role="alert">' + esc(String(md.error)) + '</div>' : '') +
      '<p class="hint">Драйвер необязателен и не входит в основную поставку. Без него всё работает через SendInput, как раньше. При обнаружении античита драйвер не используется никогда; обновления — в карточке «Обновления».</p>' +
    '</div>';
  }
  function feedbackModeLabel(mode) {
    if (mode === 'off') return 'Выключены';
    if (mode === 'full') return 'Полные эффекты (включая Bluetooth)';
    return 'Авто: USB — полные эффекты, Bluetooth — экономия заряда';
  }
  function gyroRangeMeta(key) {
    if (key === 'gyro_sensitivity') return { digits: 1, unit: 'px/°' };
    if (key === 'gyro_deadzone') return { digits: 2, unit: '°/с' };
    if (key === 'gyro_smoothing_ms') return { digits: 0, unit: 'мс' };
    if (key === 'gyro_smooth_threshold') return { digits: 0, unit: '°/с' };
    if (key === 'gyro_accel_strength') return { digits: 2, unit: '×' };
    if (key === 'gyro_accel_max') return { digits: 1, unit: '×' };
    if (key === 'gyro_accel_ref') return { digits: 0, unit: '°/с' };
    if (key === 'gyro_accel_exp') return { digits: 2, unit: '' };
    return { digits: 2, unit: '' };
  }
  function gyroDefaults() {
    return {
      gyro_enabled: false, gyro_activation: 'l3', gyro_sensitivity: 12, gyro_deadzone: 0.4,
      gyro_smoothing_ms: 25, gyro_smooth_threshold: 8, gyro_accel_strength: 0.5, gyro_accel_max: 2,
      gyro_accel_ref: 80, gyro_accel_exp: 1.3, gyro_invert_x: false, gyro_invert_y: false
    };
  }
  const GYRO_PROFILE_KEYS = [
    'gyro_enabled', 'gyro_activation', 'gyro_sensitivity', 'gyro_deadzone', 'gyro_smoothing_ms',
    'gyro_smooth_threshold', 'gyro_accel_strength', 'gyro_accel_max', 'gyro_accel_ref',
    'gyro_accel_exp', 'gyro_invert_x', 'gyro_invert_y'
  ];
  function profileGyroFromGlobal() {
    const g = gyroState();
    const out = {};
    GYRO_PROFILE_KEYS.forEach(function (k) { out[k] = g[k]; });
    return out;
  }
  function gyroState() {
    return Object.assign(gyroDefaults(), (state.config && state.config.base) || {});
  }
  function gyroActivationOpts(cur) {
    const opts = [
      ['l3', 'Удержание L3 (рекомендуется)'],
      ['always', 'Всегда (реагирует на любое движение)'],
      ['l2', 'Удержание L2'],
      ['r2', 'Удержание R2'],
      ['l1', 'Удержание L1'],
      ['r1', 'Удержание R1'],
      ['r3', 'Удержание R3'],
      ['touchpad_click', 'Удержание клика тачпада']
    ];
    return opts.map(function (o) {
      return '<option value="' + o[0] + '"' + (cur === o[0] ? ' selected' : '') + '>' + o[1] + '</option>';
    }).join('');
  }
  function gyroActivationInfo(mode) {
    const map = {
      always: { hold: false, button: '', label: 'Всегда' },
      l2: { hold: true, button: 'L2', label: 'удерживая L2' },
      r2: { hold: true, button: 'R2', label: 'удерживая R2' },
      l1: { hold: true, button: 'L1', label: 'удерживая L1' },
      r1: { hold: true, button: 'R1', label: 'удерживая R1' },
      l3: { hold: true, button: 'L3', label: 'удерживая L3' },
      r3: { hold: true, button: 'R3', label: 'удерживая R3' },
      touchpad_click: { hold: true, button: 'клик тачпада', label: 'удерживая клик тачпада' }
    };
    return map[mode] || map.l3;
  }
  function gyroRangeHtml(key, label, min, max, step, digits, unit) {
    const g = gyroState();
    const v = clamp(num(g[key], min), min, max);
    return '<label class="mini-field"><span class="field-label-line"><span>' + label + '</span><output class="field-output" data-gyro-out="' + key + '">' + fmtNum(v, digits) + (unit ? ' ' + unit : '') + '</output></span>' +
      '<input type="range" min="' + min + '" max="' + max + '" step="' + step + '" value="' + v + '" data-gyro-range="' + key + '"></label>';
  }
  function gyroVerifyHint(g, live) {
    if (!g.gyro_enabled) return 'Включите прицеливание, чтобы проверить направление.';
    const act = gyroActivationInfo(g.gyro_activation);
    let hint = act.hold
      ? 'Зажмите ' + act.button + ' и наклоните контроллер вправо — стрелка должна показать «вправо».'
      : 'Наклоните контроллер вправо — стрелка должна показать «вправо».';
    hint += ' Если направление обратное, включите инверсию нужной оси.';
    if (live && live.motion && live.motion.valid === false) hint += ' Нужен полный отчёт (USB или Bluetooth enhanced).';
    return hint;
  }
  function gyroVerifyHtml() {
    const g = gyroState();
    return '<div class="gyro-verify" data-gyro-verify="1">' +
      '<div class="gyro-verify-head"><div><b>Проверка направления</b><small data-gyro-verify-hint>' + esc(gyroVerifyHint(g, state.live || {})) + '</small></div>' +
        '<div class="gyro-verify-live"><span class="gyro-arrow" data-gyro-arrow aria-hidden="true">•</span><span class="gyro-dir" data-gyro-dir>—</span></div></div>' +
      '<div class="gyro-verify-stats"><span>Сырые оси X/Y/Z: <b data-gyro-raw>—</b></span><span>Прицеливание: <b data-gyro-aim>—</b></span></div>' +
      '<div class="pe-toggle-grid gyro-verify-inv">' +
        '<label class="switch-row"><span class="switch switch-sm"><input type="checkbox" data-gyro-invert="x"' + (g.gyro_invert_x ? ' checked' : '') + '><span class="switch-track"></span></span>' +
          '<span class="switch-copy"><b>Инвертировать горизонталь</b><small>Поменять местами поворот влево/вправо.</small></span></label>' +
        '<label class="switch-row"><span class="switch switch-sm"><input type="checkbox" data-gyro-invert="y"' + (g.gyro_invert_y ? ' checked' : '') + '><span class="switch-track"></span></span>' +
          '<span class="switch-copy"><b>Инвертировать вертикаль</b><small>Поменять местами наклон вверх/вниз.</small></span></label>' +
      '</div>' +
    '</div>';
  }
  function gyroCardBodyHtml() {
    const g = gyroState();
    return '<label class="switch-row"><span class="switch"><input type="checkbox" data-gyro-toggle="gyro_enabled"' + (g.gyro_enabled ? ' checked' : '') + '><span class="switch-track"></span></span>' +
        '<span class="switch-copy"><b>Включить прицеливание гироскопом</b><small>По умолчанию выключено и включается только при удержании L3; в handoff, паузе, античите и при захвате ввода Swipe-KeyPad молчит.</small></span></label>' +
      '<div class="form-grid">' +
        '<label class="mini-field"><span>Когда работает прицеливание</span><select class="select" data-gyro-select="gyro_activation">' + gyroActivationOpts(g.gyro_activation) + '</select>' +
          '<span class="hint">«Удержание» включает гироскоп только пока зажата выбранная кнопка (рекомендуется L3 — она не занята в профилях). Кнопка при этом продолжает выполнять своё назначение. «Всегда» двигает курсор при любом движении контроллера.</span></label>' +
        gyroRangeHtml('gyro_sensitivity', 'Чувствительность', 1, 200, 0.5, 1, 'px/°') +
        gyroRangeHtml('gyro_deadzone', 'Мёртвая зона', 0, 10, 0.05, 2, '°/с') +
        gyroRangeHtml('gyro_smoothing_ms', 'Сглаживание (медленно)', 0, 250, 5, 0, 'мс') +
        gyroRangeHtml('gyro_smooth_threshold', 'Порог сглаживания', 0, 100, 1, 0, '°/с') +
        gyroRangeHtml('gyro_accel_strength', 'Динамическое ускорение', 0, 6, 0.05, 2, '×') +
        gyroRangeHtml('gyro_accel_max', 'Максимум ускорения', 1, 8, 0.1, 1, '×') +
        gyroRangeHtml('gyro_accel_ref', 'Скорость отклика', 10, 600, 5, 0, '°/с') +
        gyroRangeHtml('gyro_accel_exp', 'Кривая ускорения', 0.3, 3.0, 0.05, 2, '') +
      '</div>' +
      gyroVerifyHtml() +
      '<p class="hint">Оси: поворот вправо/влево → курсор X, наклон вверх/вниз → курсор Y. Сглаживание действует на медленных движениях (плавные линии), выше порога скорость проходит без задержки; динамическое ускорение повышает чувствительность на быстрых разворотах. Нулевой дрейф гироскопа подстраивается автоматически, пока контроллер лежит неподвижно. Значения по умолчанию: 12 px/°, мёртвая зона 0.4 °/с, сглаживание 25 мс при пороге 8 °/с, ускорение до 2× на 80 °/с, активация — удержание L3.</p>';
  }
  function gyroSimpleBodyHtml() {
    const g = gyroState();
    return '<label class="switch-row"><span class="switch"><input type="checkbox" data-gyro-toggle="gyro_enabled"' + (g.gyro_enabled ? ' checked' : '') + '><span class="switch-track"></span></span>' +
        '<span class="switch-copy"><b>Включить прицеливание движением</b><small>По умолчанию работает только пока зажата L3; в handoff, паузе, античите и при захвате ввода Swipe-KeyPad молчит.</small></span></label>' +
      '<div class="form-grid">' +
        '<label class="mini-field"><span>Когда работает прицеливание</span><select class="select" data-gyro-select="gyro_activation">' + gyroActivationOpts(g.gyro_activation) + '</select></label>' +
        gyroRangeHtml('gyro_sensitivity', 'Чувствительность', 1, 200, 0.5, 1, 'px/°') +
      '</div>' +
      gyroVerifyHtml() +
      '<div class="gyro-simple-actions"><button type="button" class="btn btn-ghost btn-sm" data-simple-action="gyro-details">Тонкая настройка</button></div>';
  }
  function gyroDirection(vx, vy) {
    const dirs = [
      ['→', 'вправо'], ['↘', 'вправо и вниз'], ['↓', 'вниз'], ['↙', 'влево и вниз'],
      ['←', 'влево'], ['↖', 'влево и вверх'], ['↑', 'вверх'], ['↗', 'вправо и вверх']
    ];
    let idx = Math.round(Math.atan2(vy, vx) / (Math.PI / 4));
    idx = ((idx % 8) + 8) % 8;
    return { arrow: dirs[idx][0], text: dirs[idx][1] };
  }
  function refreshGyroCard() {
    const rawEls = $$('[data-gyro-raw]'), aimEls = $$('[data-gyro-aim]');
    const arrowEls = $$('[data-gyro-arrow]'), dirEls = $$('[data-gyro-dir]');
    const hintEls = $$('[data-gyro-verify-hint]');
    if (!rawEls.length && !aimEls.length && !arrowEls.length) return;
    const g = gyroState();
    const enabled = !!g.gyro_enabled;
    const l = state.live || {};
    const m = l.motion;
    const a = l.aim || {};
    const rawText = (m && Array.isArray(m.gyro))
      ? (m.gyro.join(' / ') + (m.valid === false ? ' · нет IMU (BT simple)' : ''))
      : 'нет данных';
    let aimText;
    if (!enabled) aimText = 'выключено';
    else if (a.active) aimText = fmtNum(num(a.speed_dps, 0), 1) + ' °/с · ' + fmtNum(num(a.gain, 0), 1) + ' px/°';
    else aimText = 'ожидание движения' + (m && m.valid === false ? ' · нужен полный отчёт (USB/BT enhanced)' : '');
    let arrow = '•', dir = enabled ? 'ожидание движения' : 'выключено';
    if (enabled && a.active) {
      const vx = num(a.vx_dps, 0), vy = num(a.vy_dps, 0);
      if (Math.hypot(vx, vy) >= 0.05) {
        const d = gyroDirection(vx, vy);
        arrow = d.arrow; dir = d.text;
      } else if (num(a.speed_dps, 0) < 0.05) {
        dir = 'без движения';
      }
    } else if (enabled) {
      const act = gyroActivationInfo(g.gyro_activation);
      dir = act.hold ? 'зажмите ' + act.button : 'ожидание';
    }
    rawEls.forEach(function (el) { el.textContent = rawText; });
    aimEls.forEach(function (el) { el.textContent = aimText; });
    arrowEls.forEach(function (el) {
      el.textContent = arrow;
      el.classList.toggle('is-active', enabled && !!a.active && arrow !== '•');
    });
    dirEls.forEach(function (el) { el.textContent = dir; });
    const hint = gyroVerifyHint(g, l);
    hintEls.forEach(function (el) { if (el.textContent !== hint) el.textContent = hint; });
  }
  function syncGyroControls() {
    if (!state.config) return;
    const g = gyroState();
    $$('[data-gyro-toggle]').forEach(function (cb) {
      if (document.activeElement !== cb) cb.checked = !!g[cb.dataset.gyroToggle];
    });
    $$('[data-gyro-invert]').forEach(function (cb) {
      const key = cb.dataset.gyroInvert === 'x' ? 'gyro_invert_x' : 'gyro_invert_y';
      if (document.activeElement !== cb) cb.checked = !!g[key];
    });
    $$('[data-gyro-select]').forEach(function (sel) {
      if (document.activeElement !== sel) sel.value = g[sel.dataset.gyroSelect] || 'l3';
    });
    $$('[data-gyro-range]').forEach(function (el) {
      const key = el.dataset.gyroRange;
      const min = num(el.min, 0), max = num(el.max, 100);
      const v = clamp(num(g[key], min), min, max);
      if (document.activeElement !== el) el.value = String(v);
      const meta = gyroRangeMeta(key);
      const out = el.closest('.mini-field') ? el.closest('.mini-field').querySelector('[data-gyro-out]') : null;
      if (out) out.textContent = fmtNum(v, meta.digits) + (meta.unit ? ' ' + meta.unit : '');
      el.style.setProperty('--fill', (max > min ? clamp((v - min) / (max - min) * 100, 0, 100) : 0).toFixed(1) + '%');
    });
  }
  function handleGyroInput(el) {
    if (!state.config) return;
    if (!state.config.base || typeof state.config.base !== 'object') state.config.base = {};
    const key = el.dataset.gyroRange;
    const v = Number(el.value);
    if (!isFinite(v)) return;
    state.config.base[key] = v;
    const meta = gyroRangeMeta(key);
    $$('[data-gyro-out="' + key + '"]').forEach(function (out) {
      out.textContent = fmtNum(v, meta.digits) + (meta.unit ? ' ' + meta.unit : '');
    });
    $$('[data-gyro-range="' + key + '"]').forEach(function (other) {
      if (other !== el && document.activeElement !== other) other.value = String(v);
      const omin = num(other.min, 0), omax = num(other.max, 100);
      other.style.setProperty('--fill', (omax > omin ? clamp((v - omin) / (omax - omin) * 100, 0, 100) : 0).toFixed(1) + '%');
    });
    refreshGyroCard();
    scheduleSave();
  }
  function handleGyroChange(el) {
    if (!state.config) return false;
    if (!state.config.base || typeof state.config.base !== 'object') state.config.base = {};
    const b = state.config.base;
    if (el.matches('[data-gyro-select]')) {
      b[el.dataset.gyroSelect] = el.value;
    } else if (el.matches('[data-gyro-toggle]')) {
      b[el.dataset.gyroToggle] = !!el.checked;
    } else if (el.matches('[data-gyro-invert]')) {
      b[el.dataset.gyroInvert === 'x' ? 'gyro_invert_x' : 'gyro_invert_y'] = !!el.checked;
    } else {
      return false;
    }
    syncGyroControls();
    refreshGyroCard();
    refreshFeedbackCard();
    scheduleSave();
    return true;
  }
  function energyCfgEnabled() {
    const app = (state.config && state.config.app) || {};
    return app.energy_saver !== false;
  }
  function energyData() {
    const live = state.live && state.live.energy;
    const disp = state.display && state.display.energy;
    return (live && typeof live === 'object') ? live : ((disp && typeof disp === 'object') ? disp : null);
  }
  function energyIdleText(secs) {
    secs = Math.max(0, num(secs, 0));
    if (secs < 60) return Math.round(secs) + ' с';
    if (secs < 3600) return Math.floor(secs / 60) + ' мин ' + Math.floor(secs % 60) + ' с';
    return Math.floor(secs / 3600) + ' ч ' + Math.floor((secs % 3600) / 60) + ' мин';
  }
  function systemEnergyCardHtml() {
    const enabled = energyCfgEnabled();
    const step = function (n, time, title, desc) {
      return '<div class="energy-step" data-energy-step="' + n + '">' +
        '<span class="energy-step-time">' + time + '</span><b>' + title + '</b><small>' + desc + '</small></div>';
    };
    return '<div class="card-head"><div><div class="eyebrow">Питание</div><h2 class="card-title">Энергосбережение геймпада</h2>' +
        '<p class="card-desc">Если с геймпадом нет ввода, приложение постепенно снижает расход батареи, особенно по Bluetooth. Любое нажатие или активная телеметрия Forza мгновенно возвращают обычный режим.</p></div>' +
        '<span class="energy-badge" id="sys-energy-state">Активен</span></div>' +
      '<label class="switch-row"><span class="switch"><input type="checkbox" id="sys-energy-saver" data-app-toggle="energy_saver"' + (enabled ? ' checked' : '') + '><span class="switch-track"></span></span>' +
        '<span class="switch-copy"><b>Экономить заряд при простое</b><small>Три фиксированных порога: 60 секунд, 5 минут и 30 минут без ввода. При выключенном тумблере поведение прежнее.</small></span></label>' +
      '<div class="energy-timeline" aria-label="Уровни энергосбережения">' +
        step(1, '60 с', 'Экономия', 'Подсветка, триггеры и вибрация выключаются; опрос эффектов реже, BT-поддержка и USB-проба реже, игровая отдача на паузе.') +
        step(2, '5 мин', 'Глубокий сон', 'Опрос эффектов раз в 5 секунд, USB-проба раз в 10 секунд; ввод по-прежнему читается для мгновенного пробуждения.') +
        step(3, '30 мин', 'Сон', 'Выходные эффекты и их опрос остановлены, USB-проба раз в 30 секунд, неактивные HID-отчёты не обрабатываются.') +
      '</div>' +
      '<div class="energy-live"><span class="status-dot" id="sys-energy-dot" data-state="active" aria-hidden="true"></span>' +
        '<span id="sys-energy-state-text">Сейчас: Активен</span><span id="sys-energy-idle" class="muted">Без ввода: —</span></div>';
  }
  function updateEnergyDom() {
    const card = $('#sys-energy-card'); if (!card) return;
    const enabled = energyCfgEnabled();
    const en = energyData() || {};
    const cb = $('#sys-energy-saver');
    if (cb && document.activeElement !== cb) cb.checked = enabled;
    const level = enabled ? clampInt(num(en.level, 0), 0, 3) : 0;
    card.dataset.level = String(level);
    card.classList.toggle('is-disabled', !enabled);
    $$('[data-energy-step]', card).forEach(function (el) {
      const s = num(el.dataset.energyStep, 0);
      el.classList.toggle('is-reached', enabled && level >= s);
      el.classList.toggle('is-current', enabled && level === s);
    });
    const label = enabled ? (en.label || 'Активен') : 'Выключено';
    setText($('#sys-energy-state'), label);
    setText($('#sys-energy-state-text'), 'Сейчас: ' + label);
    setText($('#sys-energy-idle'), enabled ? ('Без ввода: ' + energyIdleText(num(en.idle_secs, 0))) : 'Таймеры не действуют');
    const dot = $('#sys-energy-dot');
    if (dot) dot.dataset.state = !enabled ? 'off' : (level === 0 ? 'active' : (level === 3 ? 'sleep' : 'eco'));
  }
  function gameHapticsCfg() {
    const raw = (state.config && state.config.app && state.config.app.game_haptics) || {};
    return Object.assign({ enabled: false, port: 5300, rumble: true, triggers: true, gear_pulse: true }, raw);
  }
  function gameHapticsStatus() {
    const live = state.live && state.live.game_haptics;
    const disp = state.display && state.display.game_haptics;
    return (live && typeof live === 'object') ? live : ((disp && typeof disp === 'object') ? disp : {});
  }
  function gearShort(g) {
    const n = Number(g);
    if (!isFinite(n) || n === 0) return 'N';
    if (n < 0) return 'R';
    return String(n);
  }
  function gameEventLabel(ev) {
    return { gear: 'переключение передачи', impact: 'удар', rumble: 'полосы / неровность', bump: 'подвеска', slip: 'скольжение' }[String(ev || '')] || '';
  }
  function gameHapticsLiveHtml(st) {
    st = st || {};
    const cfg = gameHapticsCfg();
    if (!cfg.enabled) {
      return '<span class="game-hap-dot" data-state="off"></span><span>Игровая отдача выключена.</span>';
    }
    if (st.error) {
      return '<span class="game-hap-dot" data-state="error"></span><span>Порт ' + esc(String(cfg.port)) + ': ' + esc(String(st.error)) + '</span>';
    }
    if (st.active) {
      const ev = gameEventLabel(st.last_event);
      return '<span class="game-hap-dot" data-state="live"></span><span><b>' + esc(String(Math.round(num(st.speed_kmh, 0)))) + ' км/ч</b> · передача <b>' +
        esc(gearShort(st.gear)) + '</b> · ' + esc(String(Math.round(num(st.rpm, 0)))) + ' об/мин' +
        (ev ? ' · ' + esc(ev) : '') + '</span>';
    }
    if (st.listening) {
      return '<span class="game-hap-dot" data-state="wait"></span><span>UDP :' + esc(String(cfg.port)) + ' слушается. Включите Data Out в Forza на <code>127.0.0.1:' + esc(String(cfg.port)) + '</code>.</span>';
    }
    return '<span class="game-hap-dot" data-state="wait"></span><span>Ожидание запуска UDP-приёма…</span>';
  }
  function updateGameHapticsDom() {
    const host = $('#sys-game-haptics-live'); if (!host) return;
    const cfg = gameHapticsCfg();
    const st = gameHapticsStatus();
    const sig = JSON.stringify([cfg.enabled, cfg.port, st]);
    if (host.dataset.sig === sig) return;
    host.dataset.sig = sig;
    host.innerHTML = gameHapticsLiveHtml(st);
  }
  function feedbackCardBodyHtml() {
    const app = (state.config && state.config.app) || {};
    const mode = app.gamepad_feedback || 'auto';
    const d = state.display || {};
    const transport = d.transport === 'bluetooth' ? 'Bluetooth' : (d.transport === 'usb' ? 'USB' : '—');
    const policyText = mode === 'off'
      ? 'Эффекты отключены: контроллер не получает выходных отчётов (кроме штатного Bluetooth keepalive).'
      : (mode === 'full'
        ? 'USB: подсветка, индикатор игрока, вибрация и сопротивление L2/R2. Bluetooth: событийные эффекты без периодических записей (расходует батарею сильнее).'
        : (d.transport === 'bluetooth'
          ? 'Bluetooth: экономия заряда — светодиоды выключаются один раз, без периодических отчётов, вибрации и триггерных эффектов; при передаче управления игре подсветка восстанавливается.'
          : 'USB: цвет подсветки по режиму/античиту/низкому заряду, индикатор игрока, короткая вибрация при смене состояния и мягкое сопротивление L2/R2.'));
    const opt = function (v, label) {
      return '<option value="' + v + '"' + (mode === v ? ' selected' : '') + '>' + label + '</option>';
    };
    const gh = gameHapticsCfg();
    const ghDis = gh.enabled ? '' : ' disabled';
    const ghSwitch = function (key, title, desc) {
      return '<label class="switch-row"><span class="switch switch-sm"><input type="checkbox" data-game-hap-toggle="' + key + '"' + (gh[key] ? ' checked' : '') + ghDis + '><span class="switch-track"></span></span>' +
        '<span class="switch-copy"><b>' + title + '</b><small>' + desc + '</small></span></label>';
    };
    return '<label class="mini-field"><span>Режим эффектов</span><select class="select" data-app-select="gamepad_feedback">' +
        opt('auto', 'Авто (рекомендуется)') + opt('off', 'Выключить эффекты') + opt('full', 'Полные эффекты, в т.ч. Bluetooth') + '</select></label>' +
      '<div class="stat-grid driver-stats">' +
        '<div class="stat"><span class="stat-label">Сейчас</span><span class="stat-val">' + esc(transport) + ' · ' + esc(feedbackModeLabel(mode)) + '</span></div>' +
        '<div class="stat"><span class="stat-label">Датчики движения</span><span class="stat-val">' + (d.connected && d.has_state ? ('гироскоп и акселерометр читаются' + ((state.config && state.config.base && state.config.base.gyro_enabled) ? ' · прицеливание включено' : ' · телеметрия /api/live')) : 'нет данных') + '</span></div>' +
      '</div>' +
      '<p class="hint">' + esc(policyText) + ' Микрофон и динамик DualSense программа не записывает и не использует; аудиопотоки и голосовая катушка не затрагиваются.</p>' +
      '<div class="feedback-game" id="sys-feedback-game">' +
        '<div class="subhead"><div><div class="eyebrow">Гонки</div><b>Игровая отдача Forza Horizon (Data Out)</b></div></div>' +
        '<label class="switch-row"><span class="switch"><input type="checkbox" data-game-hap-toggle="enabled"' + (gh.enabled ? ' checked' : '') + '><span class="switch-track"></span></span>' +
          '<span class="switch-copy"><b>Включить отдачу по телеметрии Forza</b><small>UDP Data Out из Forza Horizon 5/6: переключения передач, обороты, полосы, скольжение, удары и сопротивление триггеров. Приём только локальный (127.0.0.1:порт), с других ПК пакеты не принимаются. Работает и в handoff, когда управление у игры.</small></span></label>' +
        '<div class="form-grid game-hap-grid">' +
          '<label class="mini-field"><span>UDP-порт (Data Out)</span><input type="number" class="input" data-game-hap-port min="1024" max="65535" value="' + escAttr(String(gh.port)) + '"' + ghDis + '>' +
            '<span class="hint">В Forza укажите IP <code>127.0.0.1</code> и этот порт (по умолчанию 5300). Слушается только loopback этого ПК.</span></label>' +
          '<div class="game-hap-toggles">' +
            ghSwitch('rumble', 'Вибрация', 'Моторы: передачи, обороты, полосы, скольжение и удары.') +
            ghSwitch('gear_pulse', 'Импульс переключения', 'Короткий толчок при смене передачи (часть вибрации).') +
            ghSwitch('triggers', 'Триггеры L2/R2', 'Прогрессивное сопротивление тормоза и газа; DualSense по USB.') +
          '</div>' +
        '</div>' +
        '<div class="game-hap-live" id="sys-game-haptics-live">' + gameHapticsLiveHtml(gameHapticsStatus()) + '</div>' +
        '<p class="hint">Если у Forza включены собственные эффекты DualSense, выключите их на время теста: два источника вывода будут спорить за контроллер. В меню и паузе игра шлёт <code>race_on = 0</code> — отдача автоматически ждёт гонку. NFS Underground 2 на PC не имеет телеметрии и штатной вибрации геймпада, поэтому для неё такой режим не поддерживается.</p>' +
      '</div>';
  }
  function refreshFeedbackCard() {
    const host = $('#sys-feedback-body'); if (!host) return;
    const d = state.display || {};
    const app = (state.config && state.config.app) || {};
    const sig = JSON.stringify([app.gamepad_feedback || 'auto', d.transport, d.connected, d.has_state, !!(state.config && state.config.base && state.config.base.gyro_enabled), app.game_haptics || {}]);
    if (host.dataset.sig === sig) return;
    host.dataset.sig = sig;
    host.innerHTML = feedbackCardBodyHtml();
  }
  function refreshDriverCard() {
    const host = $('#sys-driver-body'); if (!host) return;
    const d = state.display || {};
    const app = (state.config && state.config.app) || {};
    const drvMod = (updatesData().modules || []).find(function (m) { return m.id === 'hid-driver'; }) || {};
    const info = driverStatusInfo(d);
    const foldHint = $('#sys-driver-fold-hint');
    if (foldHint) foldHint.textContent = info.title + '. ' + info.text;
    const sig = JSON.stringify([d.input_backend, d.input_backend_reason, d.anti_cheat, d.mouse_driver, d.dry_run, d.mode, app.mouse_driver !== false, app.legacy_gamepad !== false, app.legacy_gamepad_emulation || 'rumblepad2', app.anticheat_action || 'passive', drvMod.installed_version, drvMod.latest_version]);
    if (host.dataset.sig === sig) return;
    host.dataset.sig = sig;
    host.innerHTML = driverCardBodyHtml(info);
  }
  function updateBackendUi() {
    const d = state.display || {};
    const ac = d.anti_cheat || {};
    const detected = Array.isArray(ac.detected) ? ac.detected.filter(Boolean) : [];
    const ib = d.input_backend || 'sendinput';
    const acActive = !!ac.active || detected.length > 0;
    const chip = $('#hdr-backend');
    if (chip) {
      chip.dataset.backend = ib;
      chip.dataset.reason = d.input_backend_reason || '';
      let text = ib === 'driver' ? 'Драйвер мыши' : 'SendInput';
      if (ib !== 'driver' && acActive) text = 'SendInput · античит';
      setText($('#hdr-backend-text'), text);
      chip.title = (ib === 'driver' ? 'Мышь работает через виртуальный драйвер DSM' : 'Мышь работает через SendInput') +
        (acActive ? ' · античит: ' + (detected.join(', ') || 'обнаружен') + ' — драйвер отключён' : '') +
        ' · ' + backendReasonLabel(d.input_backend_reason || 'starting');
    }
    refreshDriverCard();
    if (state.screen === 'simple') updateSimpleDom();
  }

  /* ---- Modular auto-updates (main app, manifest-driven extensions, HID driver) ---- */
  function updateModuleTitle(m) {
    if (m.kind === 'extension') return 'Модуль ' + (m.title || m.id || 'расширение');
    return m.title || m.id || 'Модуль';
  }
  function updateModuleKindLabel(kind) {
    if (kind === 'app') return 'приложение';
    if (kind === 'driver') return 'драйвер';
    return 'расширение';
  }
  function updateStatusLabel(status) {
    switch (status) {
      case 'available': return 'доступно обновление';
      case 'current': return 'актуально';
      case 'not_installed': return 'не установлен';
      case 'installing': return 'установка…';
      case 'done': return 'готово';
      case 'error': return 'ошибка';
      case 'checking': return 'проверка…';
      case 'unavailable': return 'нет данных';
      case 'idle': return 'ожидает проверки';
      default: return String(status || 'неизвестно');
    }
  }
  function fmtModuleSize(n) {
    n = Number(n);
    if (!isFinite(n) || n <= 0) return '';
    if (n >= 1048576) return (n / 1048576).toFixed(1).replace('.', ',') + ' МБ';
    if (n >= 1024) return Math.round(n / 1024) + ' КБ';
    return n + ' Б';
  }
  /* ---------------------------------------------------------------------- *
   *  Battery health (0.2.10-rc1): local stats + external residual capacity.
   *  HID gives only a 0..10 level (10% steps) and charge state; a real
   *  residual-capacity % can only come from an external measurement.
   * ---------------------------------------------------------------------- */
  function fmtBatteryMinutes(min) {
    if (min == null || !isFinite(Number(min))) return '—';
    const m = Math.max(0, Number(min));
    if (m < 60) return Math.round(m) + ' мин';
    const h = Math.floor(m / 60), r = Math.round(m % 60);
    return h + ' ч' + (r ? ' ' + r + ' мин' : '');
  }
  function fmtBatteryDate(ts) {
    if (!ts) return '—';
    try { return new Date(Number(ts) * 1000).toLocaleDateString('ru-RU'); } catch (_) { return '—'; }
  }
  function fmtBatteryDelta(delta) {
    const n = Number(delta) || 0;
    const sign = n > 0 ? '+' : (n < 0 ? '−' : '');
    return sign + Math.abs(n).toFixed(1).replace('.', ',') + ' п.п.';
  }
  function batteryTrendHtml(trend) {
    if (!trend || typeof trend !== 'object') return '';
    const dir = trend.direction === 'down' ? 'снижение' : (trend.direction === 'up' ? 'рост' : 'без изменений');
    const prev = Number(trend.previous_percent);
    const delta = Number(trend.delta);
    const latest = isFinite(prev) && isFinite(delta) ? Math.round((prev + delta) * 10) / 10 : null;
    const detail = (isFinite(prev) && latest != null)
      ? (' (' + String(prev).replace('.', ',') + '% → ' + String(latest).replace('.', ',') + '%)')
      : '';
    return '<p class="hint" data-battery-trend="' + escAttr(String(trend.direction || 'stable')) + '"><b>Тренд:</b> ' +
      esc(fmtBatteryDelta(delta) + ' к предыдущему измерению — ' + dir + detail) + '</p>';
  }
  function batteryReminderHtml(rem) {
    if (!rem || typeof rem !== 'object') return '';
    const due = !!rem.due;
    return '<div class="callout ' + (due ? 'callout-warn' : 'callout-info') + '" data-battery-reminder="' + (due ? 'due' : 'ok') + '">' + ICON.info +
      '<div><b>' + esc(rem.title || '') + '</b> ' + esc(rem.text || '') + '</div></div>';
  }
  function batteryHistoryHtml(h, hist) {
    if (!h || !Number(h.measurements_count)) return '';
    if (!hist || !Array.isArray(hist.measurements)) {
      return '<p class="hint" data-battery-history="loading">История измерений загружается…</p>';
    }
    const list = hist.measurements.map(function (m) {
      return '<li><span class="battery-hist-val">' + esc(String(m.residual_percent)) + '%</span>' +
        '<span class="battery-hist-meta">' + esc(fmtBatteryDate(m.measured_at)) +
        (m.method ? ' · ' + esc(m.method) : '') + '</span>' +
        (m.note ? '<small class="battery-hist-note">' + esc(m.note) + '</small>' : '') + '</li>';
    }).join('');
    return '<details class="battery-history" data-battery-history="' + escAttr(String(hist.measurements.length)) + '">' +
      '<summary>История измерений (' + esc(String(hist.measurements.length)) + ')</summary>' +
      '<ul class="battery-hist-list">' + list + '</ul></details>';
  }
  async function loadBatteryHistory(force) {
    const h = state.batteryHealth;
    if (!h || !h.measurements_count) {
      state.batteryHistory = { count: 0, measurements: [] };
      return;
    }
    if (state._battHistBusy) return;
    if (!force && state.batteryHistory && state.batteryHistory.count === h.measurements_count) return;
    state._battHistBusy = true;
    try {
      const data = await api('/api/battery/history');
      if (data && data.history) state.batteryHistory = data.history;
    } catch (err) { /* non-fatal: the card keeps the summary */ }
    state._battHistBusy = false;
    refreshBatteryDom();
  }
  function batteryBodyHtml() {
    const h = state.batteryHealth;
    if (!h || typeof h !== 'object') return '<p class="hint">Загрузка статистики батареи…</p>';
    const st = h.stats || {};
    const cur = h.current || null;
    const rec = h.recommendation || { level: 'insufficient', title: '', text: '' };
    const meas = h.measurement || null;
    const residualStatus = h.residual_status || (meas ? 'external' : 'not_measured');
    const measCount = Number(h.measurements_count) || (meas ? 1 : 0);
    const curText = cur && typeof cur.percent === 'number'
      ? (cur.percent + '% · ' + batteryStateLabel(cur) + (cur.transport === 'bluetooth' ? ' · Bluetooth' : ' · USB'))
      : 'Геймпад не подключён или уровень заряда не передаётся (в простом режиме Bluetooth заряд не приходит)';
    const cycles = st.cycles_estimate != null ? st.cycles_estimate : 0;
    const residualText = residualStatus === 'external' && meas
      ? ('Остаточная ёмкость: ' + String(meas.residual_percent) + '% (внешнее измерение, ' + fmtBatteryDate(meas.measured_at) + ')')
      : 'Остаточная ёмкость: не измерена — нужен внешний тест (лаборатория/сервис); оценка циклов не является процентом износа';
    const statsHtml =
      '<div class="stat"><span class="stat-label">Эквивалентных циклов (оценка)</span><span class="stat-val">' + esc(String(cycles)) + '</span></div>' +
      '<div class="stat"><span class="stat-label">Оценка автономности</span><span class="stat-val">' + esc(fmtBatteryMinutes(st.runtime_estimate_minutes)) + '</span></div>' +
      '<div class="stat"><span class="stat-label">Время разряда (наблюдение)</span><span class="stat-val">' + esc(fmtBatteryMinutes((Number(st.discharge_seconds) || 0) / 60)) + '</span></div>' +
      '<div class="stat"><span class="stat-label">Время заряда (наблюдение)</span><span class="stat-val">' + esc(fmtBatteryMinutes((Number(st.charge_seconds) || 0) / 60)) + '</span></div>';
    let measHtml;
    if (meas) {
      measHtml = '<div class="callout callout-info" data-battery-measurement="1"><div><b>Остаточная ёмкость: ' + esc(String(meas.residual_percent)) + '%</b> (внешнее измерение от ' + esc(fmtBatteryDate(meas.measured_at)) + ', ' + esc(meas.method || 'внешнее измерение') + ')' +
        (meas.note ? '<br><small>' + esc(meas.note) + '</small>' : '') +
        (measCount > 1 ? '<br><small>История измерений: ' + measCount + '</small>' : '') + '</div></div>' +
        '<div class="ov-pos-actions"><button type="button" class="btn btn-soft btn-sm" data-battery-clear="1"' + (state.batteryBusy ? ' disabled' : '') + '>Удалить последнее измерение</button></div>';
    } else {
      measHtml = '<div data-battery-form="1" class="battery-form">' +
        '<label class="mini-field"><span>Остаточная ёмкость, % от исходной</span><input class="input" type="number" min="0.1" max="100" step="0.1" inputmode="decimal" data-battery-input="residual" placeholder="например, 82"></label>' +
        '<label class="mini-field"><span>Метод / где измерено</span><input class="input" type="text" maxlength="120" data-battery-input="method" placeholder="лаборатория, сервис, стенд"></label>' +
        '<label class="mini-field"><span>Заметка</span><input class="input" type="text" maxlength="500" data-battery-input="note" placeholder="необязательно"></label>' +
        '<button type="button" class="btn btn-primary btn-sm" data-battery-save="1"' + (state.batteryBusy ? ' disabled' : '') + '>Сохранить измерение</button>' +
        '</div>';
    }
    const tone = (rec.level === 'replace' || rec.level === 'monitor') ? 'callout-warn' : 'callout-muted';
    return '<div data-battery-summary="1" data-battery-recommendation="' + escAttr(rec.level || 'insufficient') + '" data-battery-has-measurement="' + (meas ? '1' : '0') + '" data-battery-residual-status="' + escAttr(residualStatus) + '" data-battery-measurements-count="' + escAttr(String(measCount)) + '"' +
      (meas ? ' data-battery-residual="' + escAttr(String(meas.residual_percent)) + '"' : '') +
      ' data-battery-cycles="' + escAttr(String(cycles)) + '">' +
      '<p class="hint"><b>Сейчас:</b> ' + esc(curText) + '</p>' +
      '<p class="hint" data-battery-residual-line="1"><b>' + esc(residualText) + '</b></p>' +
      batteryTrendHtml(h.trend) +
      batteryReminderHtml(h.reminder) +
      '<div class="stat-grid">' + statsHtml + '</div>' +
      '<div class="callout ' + tone + '">' + ICON.info + '<div><b>' + esc(rec.title || '') + '</b> ' + esc(rec.text || '') + '</div></div>' +
      '<div class="ov-pos-actions"><button type="button" class="btn btn-soft btn-sm" data-battery-export="1"' + (state.batteryBusy ? ' disabled' : '') + '>Экспорт CSV</button></div>' +
      '<p class="hint">' + esc(h.level_note || '') + '</p>' +
      '<p class="hint">' + esc(h.method_note || '') + '</p>' +
      measHtml +
      batteryHistoryHtml(h, state.batteryHistory) +
      '</div>';
  }
  function refreshBatteryDom() {
    const views = $$('[data-battery-view]');
    if (!views.length) return;
    const ae = document.activeElement;
    if (ae && ae.matches && ae.matches('[data-battery-input]')) return;
    const html = batteryBodyHtml();
    views.forEach(function (v) {
      if (v.dataset.batteryRendered === html) return;
      v.dataset.batteryRendered = html;
      v.innerHTML = html;
    });
  }
  function batteryCardHtml() {
    return '<div class="card-head"><div><div class="eyebrow">Батарея</div><h2 class="card-title">Износ и остаточная ёмкость</h2>' +
      '<p class="card-desc">DualSense сообщает только уровень заряда шагом 10% и статус. Приложение копит локальную статистику разряда и заряда, а остаточную ёмкость в % от исходной берёт только из внешнего измерения: метод Chalmers требует доступа к ячейке и через HID геймпада недоступен.</p></div></div>' +
      '<div data-battery-view="1"></div>';
  }
  async function saveBatteryMeasurement(box) {
    if (state.batteryBusy || state.sessionExpired) return;
    const resEl = box.querySelector('[data-battery-input="residual"]');
    const raw = resEl ? String(resEl.value || '').replace(',', '.').trim() : '';
    const residual = parseFloat(raw);
    if (!raw || !isFinite(residual) || residual < 0.1 || residual > 100) {
      makeToast('Укажите остаточную ёмкость от 0,1 до 100%', 'error', 4200);
      if (resEl) { try { resEl.focus(); } catch (_) {} }
      return;
    }
    const methodEl = box.querySelector('[data-battery-input="method"]');
    const noteEl = box.querySelector('[data-battery-input="note"]');
    state.batteryBusy = true;
    try {
      const data = await api('/api/battery/measurement', { method: 'POST', body: {
        residual_percent: residual,
        method: methodEl ? String(methodEl.value || '') : '',
        note: noteEl ? String(noteEl.value || '') : '',
      } });
      if (data && data.battery) { state.batteryHealth = data.battery; state._battSig = JSON.stringify(data.battery); }
      loadBatteryHistory(true);
      makeToast('Внешнее измерение сохранено', 'success', 2600);
    } catch (err) {
      if (!err.unauthorized) makeToast('Не удалось сохранить измерение: ' + err.message, 'error', 5000);
    }
    state.batteryBusy = false;
    refreshBatteryDom();
  }
  async function clearBatteryMeasurement() {
    if (state.batteryBusy || state.sessionExpired) return;
    state.batteryBusy = true;
    try {
      const data = await api('/api/battery/measurement', { method: 'DELETE' });
      if (data && data.battery) { state.batteryHealth = data.battery; state._battSig = JSON.stringify(data.battery); }
      loadBatteryHistory(true);
      makeToast('Последнее внешнее измерение удалено', 'info', 2400);
    } catch (err) {
      if (!err.unauthorized) makeToast('Не удалось удалить измерение: ' + err.message, 'error', 5000);
    }
    state.batteryBusy = false;
    refreshBatteryDom();
  }
  async function exportBatteryCsv() {
    if (state.batteryBusy || state.sessionExpired) return;
    state.batteryBusy = true;
    try {
      const res = await fetch('/api/battery/export.csv', { headers: { 'X-DSM-Token': state.token || '' }, cache: 'no-store', credentials: 'omit' });
      if (res.status === 401) { sessionExpired(); throw new Error('Сессия устарела'); }
      if (!res.ok) throw new Error('HTTP ' + res.status);
      const blob = await res.blob();
      const url = URL.createObjectURL(blob);
      const a = document.createElement('a');
      a.href = url;
      a.download = 'battery-telemetry.csv';
      document.body.appendChild(a);
      a.click();
      setTimeout(function () { try { document.body.removeChild(a); URL.revokeObjectURL(url); } catch (_) {} }, 500);
      makeToast('CSV с телеметрией батареи сохранён', 'success', 2600);
    } catch (err) {
      if (!err.unauthorized) makeToast('Не удалось экспортировать CSV: ' + err.message, 'error', 5000);
    }
    state.batteryBusy = false;
    refreshBatteryDom();
  }
  /* ---------------------------------------------------------------------- *
   *  License / entitlement status (edition-aware)
   * ---------------------------------------------------------------------- */
  function licenseSourceLabel(src) {
    if (src === 'offline_license') return 'офлайн-лицензия (токен устройства)';
    if (src === 'steam') return 'Steam (владение подтверждено)';
    if (src === 'mock') return 'QA/Mock-режим';
    return 'не активирована';
  }
  function licenseStatusText() {
    const l = state.license;
    if (!l || typeof l !== 'object') return 'Лицензия: нет данных';
    const ents = Array.isArray(l.entitlements) && l.entitlements.length ? l.entitlements.join(', ') : 'нет';
    return 'Лицензия: ' + licenseSourceLabel(l.source) + ' · ' + (l.gating_enabled ? 'платные модули ограничены' : 'все функции доступны') + ' · доступно: ' + ents;
  }
  function licenseBodyHtml() {
    const l = state.license;
    if (!l || typeof l !== 'object') return '<p class="hint">Загрузка статуса лицензии…</p>';
    const products = Array.isArray(l.products) ? l.products : [];
    const rows = products.map(function (p) {
      return '<li>' + esc(p.name || p.id) + ' — ' + (p.owned ? 'есть' : 'нет') + '</li>';
    }).join('');
    return '<div data-license-summary="1" data-license-source="' + escAttr(String(l.source || 'none')) + '" data-license-gating="' + (l.gating_enabled ? 'on' : 'off') + '">' +
      '<p class="hint"><b>Статус:</b> ' + esc(licenseSourceLabel(l.source)) + ' · ' + (l.gating_enabled ? 'платные модули ограничены' : 'все функции доступны') + '</p>' +
      '<ul class="hint">' + rows + '</ul>' +
      '<p class="hint">' + esc(l.note || '') + '</p></div>';
  }
  function updateLicenseDom() {
    const line = $('#simple-license-line');
    if (line) {
      const l = state.license || {};
      line.textContent = licenseStatusText();
      line.dataset.licenseSource = String(l.source || 'none');
      line.dataset.licenseGating = l.gating_enabled ? 'on' : 'off';
    }
    const body = $('#sys-license-body');
    if (body) body.innerHTML = licenseBodyHtml();
  }

  /* ---------------------------------------------------------------------- *
   *  About / Credit screen (0.2.10-rc8)
   * ---------------------------------------------------------------------- */
  const ABOUT_DOCS = [
    ['release_notes', 'Release notes', 'Что нового в текущей версии'],
    ['third_party', 'Third-party components', 'Сторонние компоненты и их лицензии'],
    ['eula', 'Пользовательское соглашение', 'EULA — условия использования'],
    ['license_policy', 'Лицензионная политика', 'Редакции, модули и обновления'],
    ['license', 'Текст лицензии', 'LICENSE — краткая лицензия ядра'],
  ];
  function aboutInlineMd(s) {
    let t = esc(String(s == null ? '' : s));
    t = t.replace(/`([^`]+)`/g, '<code class="inline-code">$1</code>');
    t = t.replace(/\*\*([^*]+)\*\*/g, '<b>$1</b>');
    t = t.replace(/\[([^\]]+)\]\((https?:\/\/[^)\s]+)\)/g, '<a href="$2" target="_blank" rel="noopener noreferrer">$1</a>');
    return t;
  }
  // Small offline markdown renderer: headings, paragraphs, lists, bold, code
  // and http(s) links. Everything is escaped first, so bundled docs can never
  // inject HTML or scripts into the page.
  function aboutMdToHtml(md) {
    const lines = String(md == null ? '' : md).replace(/\r\n?/g, '\n').split('\n');
    const out = [];
    let para = [];
    let list = null;
    const flushPara = function () {
      if (!para.length) return;
      out.push('<p>' + para.map(aboutInlineMd).join(' ') + '</p>');
      para = [];
    };
    const flushList = function () {
      if (!list) return;
      out.push('</' + list + '>');
      list = null;
    };
    lines.forEach(function (raw) {
      const line = raw.replace(/\s+$/, '');
      if (!line.trim()) { flushPara(); flushList(); return; }
      const h = line.match(/^(#{1,3})\s+(.+)$/);
      if (h) {
        flushPara(); flushList();
        const tag = h[1].length === 1 ? 'h3' : (h[1].length === 2 ? 'h4' : 'h5');
        out.push('<' + tag + ' class="md-h">' + aboutInlineMd(h[2]) + '</' + tag + '>');
        return;
      }
      const ul = line.match(/^\s*[-*]\s+(.+)$/);
      if (ul) {
        flushPara();
        if (list !== 'ul') { flushList(); out.push('<ul>'); list = 'ul'; }
        out.push('<li>' + aboutInlineMd(ul[1]) + '</li>');
        return;
      }
      const ol = line.match(/^\s*\d+[.)]\s+(.+)$/);
      if (ol) {
        flushPara();
        if (list !== 'ol') { flushList(); out.push('<ol>'); list = 'ol'; }
        out.push('<li>' + aboutInlineMd(ol[1]) + '</li>');
        return;
      }
      flushList();
      para.push(line.trim());
    });
    flushPara(); flushList();
    return out.join('');
  }
  function aboutShellHtml() {
    const docs = ABOUT_DOCS.map(function (d, i) {
      return '<details class="card about-doc" data-about-doc="' + d[0] + '"' + (i === 0 ? ' open' : '') + '>' +
        '<summary><span class="about-doc-title">' + esc(d[1]) + '</span><span class="about-doc-hint">' + esc(d[2]) + '</span></summary>' +
        '<div class="about-doc-body md-body" data-about-body="' + d[0] + '"><p class="hint">Загрузка…</p></div></details>';
    }).join('');
    return '<div class="about-wrap">' +
      '<div class="card about-hero">' +
        '<div class="about-splash"><img id="about-splash-img" src="/credit-splash.svg" alt="Логотип Just4Sense" width="1200" height="480" decoding="async"></div>' +
        '<div class="about-hero-copy">' +
          '<dl class="about-meta">' +
            '<div><dt>Версия</dt><dd id="about-version">—</dd></div>' +
            '<div><dt>Редакция</dt><dd id="about-edition">—</dd></div>' +
            '<div><dt>Документы</dt><dd>Встроены в приложение · работают офлайн</dd></div>' +
          '</dl>' +
          '<p class="about-unlock-note" id="about-unlock-note" role="status" hidden></p>' +
          '<p class="about-error" id="about-error" role="status" hidden></p>' +
          '<button type="button" class="btn btn-soft btn-sm" data-about-retry hidden>Повторить загрузку</button>' +
        '</div>' +
      '</div>' +
      '<div class="about-docs">' + docs +
        '<section class="card about-doc about-license-card" id="sys-license-card" aria-label="Статус лицензии">' +
          '<div class="about-license-head"><h3 class="about-doc-title">Лицензионный статус</h3><span class="about-doc-hint">Текущее состояние редакции и модулей</span></div>' +
          '<div id="sys-license-body" class="about-license-body"></div>' +
        '</section>' +
      '</div>' +
      '<footer class="about-foot"><span id="about-copyright">© 2026 Just4Sense product of Just4KL brand. All rights reserved.</span></footer>' +
    '</div>';
  }
  function fillAboutDom() {
    const a = state.about;
    if (!a || typeof a !== 'object') return;
    const ver = $('#about-version'); if (ver) ver.textContent = [a.version || '', a.version_label || ''].filter(Boolean).join(' · ');
    const ed = $('#about-edition'); if (ed) ed.textContent = a.edition_title || a.edition || '—';
    const cp = $('#about-copyright'); if (cp && a.copyright) cp.textContent = a.copyright;
    const secs = (a.sections && typeof a.sections === 'object') ? a.sections : {};
    ABOUT_DOCS.forEach(function (d) {
      const body = document.querySelector('[data-about-body="' + d[0] + '"]');
      if (body) body.innerHTML = aboutMdToHtml(secs[d[0]] || '');
    });
    if (a.license && typeof a.license === 'object') state.license = a.license;
    updateLicenseDom();
  }
  async function loadAbout(force) {
    if (state.aboutLoading) return;
    if (state.about && !force) { fillAboutDom(); return; }
    state.aboutLoading = true; state.aboutError = '';
    const errEl = $('#about-error'); if (errEl) { errEl.hidden = true; errEl.textContent = ''; }
    const retry = document.querySelector('#screen-about [data-about-retry]'); if (retry) retry.hidden = true;
    try {
      const resp = await api('/api/about');
      if (resp && resp.about && typeof resp.about === 'object') {
        state.about = resp.about;
        fillAboutDom();
      } else {
        throw new Error('Пустой ответ о программе');
      }
    } catch (err) {
      if (!err.unauthorized) {
        state.aboutError = err.message || 'Не удалось загрузить сведения';
        const e = $('#about-error'); if (e) { e.hidden = false; e.textContent = state.aboutError; }
        const r = document.querySelector('#screen-about [data-about-retry]'); if (r) r.hidden = false;
      }
    }
    state.aboutLoading = false;
  }
  function renderAboutScreen() {
    const host = $('#screen-about'); if (!host) return;
    if (!host.dataset.ready) { host.innerHTML = aboutShellHtml(); host.dataset.ready = '1'; }
    if (state.about) fillAboutDom(); else { updateLicenseDom(); loadAbout(false); }
  }

  // ---- 0.2.10-beta-rc9.5: Electronika gamepad via the existing live stream ----
  // The gamepad already arrives through /api/stream (state.live, the same
  // snapshot that drives the gamepad diagram). Electronika has no separate
  // browser Gamepad API poll: pushElectronikaPad() forwards the live state
  // to window.Electronika.setPad(). While the Electronika screen is active and
  // focused the UI also asks the host to mute built-in profile/system bindings
  // (POST /api/electronika/active, 5 s TTL refreshed every 2 s) so D-pad/×/Options/
  // L1/R1 reach the game instead of triggering browser shortcuts.
  let electronikaCaptureOn = false;
  let electronikaCaptureTimer = null;
  function electronikaShouldCapture() {
    return state.screen === 'electronika' && !!state.booted && !state.sessionExpired
      && document.visibilityState === 'visible'
      && (typeof document.hasFocus !== 'function' || document.hasFocus());
  }
  function pushElectronikaPad() {
    if (window.Electronika && typeof window.Electronika.setPad === 'function') {
      window.Electronika.setPad(state.live || null, !!(state.display && state.display.connected));
    }
  }
  function postElectronikaCapture(active, keepalive) {
    if (!state.token) return Promise.resolve();
    try {
      return fetch('/api/electronika/active', {
        method: 'POST', keepalive: !!keepalive, credentials: 'omit', cache: 'no-store',
        headers: { 'X-DSM-Token': state.token, 'Content-Type': 'application/json' },
        body: JSON.stringify({ active: !!active }),
      }).then(function (res) { if (res.status === 401) sessionExpired(); }).catch(function () {});
    } catch (_) { return Promise.resolve(); }
  }
  // 0.2.11: Electronika game-audio bridge. The game screen sends the cartridge
  // descriptor; the host audio engine builds instruments, a theme score and
  // effects, then receives sfx events while the game runs. Everything is
  // offline/lazy: preparing does not open WASAPI until a sound is actually played.
  async function electronikaAudioDownload(container, bits) {
    const body = { container: container === 'flac' ? 'flac' : 'wav', bits: bits || 16 };
    const res = await fetch('/api/electronika/audio/export', {
      method: 'POST',
      headers: { 'X-DSM-Token': state.token || '', 'Content-Type': 'application/json' },
      body: JSON.stringify(body), cache: 'no-store', credentials: 'omit',
    });
    if (res.status === 401) { sessionExpired(); const e = new Error('Сессия устарела'); e.unauthorized = true; throw e; }
    const ctype = (res.headers.get('Content-Type') || '').toLowerCase();
    if (!res.ok || ctype.indexOf('audio/') !== 0) {
      let msg = 'Ошибка экспорта (HTTP ' + res.status + ')';
      try { const data = await res.json(); if (data && data.error) msg = data.error; } catch (_) {}
      throw new Error(msg);
    }
    const cd = res.headers.get('Content-Disposition') || '';
    const match = /filename="([^"]+)"/.exec(cd);
    const filename = match ? match[1] : (body.container === 'flac' ? 'electronika-preview.flac' : 'electronika-preview.wav');
    const blob = await res.blob();
    const url = URL.createObjectURL(blob);
    const anchor = document.createElement('a');
    anchor.href = url; anchor.download = filename;
    document.body.appendChild(anchor); anchor.click(); anchor.remove();
    setTimeout(function () { URL.revokeObjectURL(url); }, 1500);
    return { filename: filename, bytes: blob.size };
  }
  function electronikaHostBridge() {
    const pick = function (r) { return (r && r.electronika) || null; };
    return {
      prepare: function (descriptor) {
        return api('/api/electronika/audio/prepare', { method: 'POST', body: descriptor }).then(pick);
      },
      event: function (name) {
        return api('/api/electronika/audio/event', { method: 'POST', body: { name: name }, keepalive: true }).then(pick);
      },
      events: function (names) {
        return api('/api/electronika/audio/events', { method: 'POST', body: { events: names }, keepalive: true }).then(pick);
      },
      pause: function () {
        return api('/api/electronika/audio/pause', { method: 'POST', body: {}, keepalive: true }).then(pick).catch(function () { return null; });
      },
      resume: function () {
        return api('/api/electronika/audio/resume', { method: 'POST', body: {}, keepalive: true }).then(pick).catch(function () { return null; });
      },
      music: function (gain) {
        return api('/api/electronika/audio/music', { method: 'POST', body: { gain: gain } }).then(pick);
      },
      theme: function () {
        return api('/api/electronika/audio/theme', { method: 'POST', body: {} }).then(pick);
      },
      preview: function () {
        return api('/api/electronika/audio/preview', { method: 'POST', body: {} }).then(pick);
      },
      stop: function () {
        return api('/api/electronika/audio/stop', { method: 'POST', body: {}, keepalive: true }).then(pick).catch(function () { return null; });
      },
      status: function () {
        return api('/api/electronika/audio/status').then(pick).catch(function () { return null; });
      },
      download: electronikaAudioDownload,
    };
  }
  function syncElectronikaCapture() {
    const want = electronikaShouldCapture();
    if (want) {
      if (!electronikaCaptureOn) { electronikaCaptureOn = true; postElectronikaCapture(true, false); }
      if (!electronikaCaptureTimer) {
        electronikaCaptureTimer = setInterval(function () {
          if (!electronikaShouldCapture()) { syncElectronikaCapture(); return; }
          postElectronikaCapture(true, false);
        }, 2000);
      }
    } else {
      if (electronikaCaptureTimer) { clearInterval(electronikaCaptureTimer); electronikaCaptureTimer = null; }
      if (electronikaCaptureOn) { electronikaCaptureOn = false; postElectronikaCapture(false, false); }
    }
  }
  function renderElectronikaScreen() {
    const host = $('#screen-electronika'); if (!host) return;
    if (window.Electronika && typeof window.Electronika.mount === 'function') {
      if (typeof window.Electronika.setHostBridge === 'function') window.Electronika.setHostBridge(electronikaHostBridge());
      window.Electronika.mount(host);
      window.Electronika.setActive(true);
      pushElectronikaPad();
      syncElectronikaCapture();
    } else {
      host.innerHTML = '<div class="card about-doc"><div class="about-doc-body"><p class="hint">Движок «Электроники» не загружен.</p></div></div>';
    }
  }

  function handleBatteryControlClick(e) {
    const save = e.target.closest('[data-battery-save]');
    if (save) {
      if (!save.disabled) {
        const box = save.closest('[data-battery-form]');
        if (box) saveBatteryMeasurement(box);
      }
      return true;
    }
    const clr = e.target.closest('[data-battery-clear]');
    if (clr) { if (!clr.disabled) clearBatteryMeasurement(); return true; }
    const exp = e.target.closest('[data-battery-export]');
    if (exp) { if (!exp.disabled) exportBatteryCsv(); return true; }
    return false;
  }

  function updatesData() {
    const u = (state.updates && typeof state.updates === 'object' && !Array.isArray(state.updates)) ? state.updates : {};
    const app = (state.config && state.config.app) || {};
    // Local config is the source of truth for the controls while the debounced
    // save is still in flight; server data supplies versions and statuses.
    const merged = Object.assign({
      source_title: 'GitHub Releases',
      source_url: 'https://github.com/Just4kL/dualsense-mouse/releases',
      checking: false, checked_at: null, error: null, busy: null, busy_stage: null,
      queued: 0, any_available: false, modules: [], channel: 'prerelease', auto_update: false,
      hide_pin_from_capture: false,
      security: { pin_required: app.update_pin_required === true, pin_configured: false },
    }, u, {
      auto_update: app.auto_update === true,
      hide_pin_from_capture: app.hide_pin_from_capture === true,
      channel: app.update_channel === 'stable' ? 'stable' : 'prerelease',
      modules: Array.isArray(u.modules) ? u.modules : [],
    });
    if (app.update_pin_required !== undefined) {
      const sec = (u.security && typeof u.security === 'object' && !Array.isArray(u.security)) ? u.security : {};
      merged.security = Object.assign({ pin_configured: false }, sec, { pin_required: app.update_pin_required === true });
    }
    return merged;
  }
  function updateChangelogHtml(m) {
    const entries = Array.isArray(m.changelog) ? m.changelog : [];
    if (!entries.length) return '';
    const parts = entries.map(function (e) {
      const notes = Array.isArray(e.notes) ? e.notes : [];
      if (!notes.length) return '';
      return '<div class="upd-cl-entry"><div class="upd-cl-ver"><span>v' + esc(String(e.version || '')) + '</span>' +
        (e.date ? '<small>' + esc(String(e.date)) + '</small>' : '') + '</div><ul>' +
        notes.map(function (n) { return '<li>' + esc(String(n)) + '</li>'; }).join('') + '</ul></div>';
    }).filter(Boolean);
    if (!parts.length) return '';
    return '<details class="upd-changelog"><summary class="upd-changelog-title">Список изменений</summary><div class="upd-changelog-body">' + parts.join('') + '</div></details>';
  }
  // Natural version comparison (0.2.10-beta-rc6 < rc7 < rc10, stable > pre).
  function versionCmp(a, b) {
    function parse(v) {
      const s = String(v || '').trim().replace(/^v/i, '').split('+')[0];
      const i = s.indexOf('-');
      const core = i >= 0 ? s.slice(0, i) : s;
      const pre = i >= 0 ? s.slice(i + 1) : '';
      const nums = core.split('.').map(function (x) { return parseInt(x, 10) || 0; });
      while (nums.length < 3) nums.push(0);
      return { nums: nums, pre: pre ? pre.split('.') : [] };
    }
    function cmpId(x, y) {
      const ax = x.match(/\d+|\D+/g) || [], bx = y.match(/\d+|\D+/g) || [];
      const n = Math.max(ax.length, bx.length);
      for (let i = 0; i < n; i++) {
        if (i >= ax.length) return -1;
        if (i >= bx.length) return 1;
        const na = /^\d+$/.test(ax[i]), nb = /^\d+$/.test(bx[i]);
        if (na && nb) { const d = Number(ax[i]) - Number(bx[i]); if (d) return d < 0 ? -1 : 1; }
        else if (na !== nb) return na ? -1 : 1;
        else if (ax[i] !== bx[i]) return ax[i] < bx[i] ? -1 : 1;
      }
      return 0;
    }
    const A = parse(a), B = parse(b);
    for (let i = 0; i < 3; i++) { if (A.nums[i] !== B.nums[i]) return A.nums[i] < B.nums[i] ? -1 : 1; }
    if (!A.pre.length && !B.pre.length) return 0;
    if (!A.pre.length) return 1;
    if (!B.pre.length) return -1;
    const m = Math.max(A.pre.length, B.pre.length);
    for (let i = 0; i < m; i++) {
      if (i >= A.pre.length) return -1;
      if (i >= B.pre.length) return 1;
      const c = cmpId(A.pre[i], B.pre[i]);
      if (c) return c;
    }
    return 0;
  }
  function versionGt(a, b) { return versionCmp(a, b) > 0; }
  function updateVersionsHtml(m) {
    const inst = m.installed_version ? String(m.installed_version) : '';
    const latest = m.latest_version ? String(m.latest_version) : '';
    const status = String(m.status || 'idle');
    const newer = !!latest && (!inst || versionGt(latest, inst));
    const showTarget = !!latest && !!inst && newer &&
      (status === 'available' || status === 'installing' || status === 'error');
    const missing = !!latest && !inst;
    if (showTarget) {
      return '<span class="upd-ver-old" title="Установленная версия">v' + esc(inst) + '</span>' +
        '<span class="upd-arrow" title="Обновить до">&gt;&gt;&gt;</span>' +
        '<span class="upd-ver-new" title="Доступная версия">v' + esc(latest) + '</span>';
    }
    if (missing && (status === 'not_installed' || status === 'checking')) {
      return '<span class="upd-ver-old is-missing">не установлен</span>' +
        '<span class="upd-arrow" title="Доступная версия">&gt;&gt;&gt;</span>' +
        '<span class="upd-ver-new" title="Доступная версия">v' + esc(latest) + '</span>';
    }
    if (inst) {
      return '<span class="upd-ver-now">v' + esc(inst) + '</span>' +
        (newer ? '<span class="upd-ver-next">доступно: v' + esc(latest) + '</span>' : '');
    }
    return '<span class="upd-ver-old is-missing">версия неизвестна</span>';
  }
  function updateModuleRowHtml(m, idx, simple) {
    if (!m || !m.id) return '';
    const id = String(m.id);
    const status = String(m.status || 'idle');
    const busy = status === 'installing';
    const err = m.error ? String(m.error) : '';
    // Simple mode: no changelog spam and no developer notes for components
    // the user does not install from here.
    const note = (simple && !busy && !err) ? '' : (m.note ? String(m.note) : '');
    const cl = simple ? '' : updateChangelogHtml(m);
    const size = fmtModuleSize(m.size);
    const localBusy = !!state.updBusyId;
    let btn = '';
    if (m.installable) {
      const label = m.installed_version == null ? 'Установить' : 'Обновить';
      const busyLabel = state.updBusyId === id ? 'Запуск…' : label;
      btn = '<button type="button" class="btn btn-primary btn-sm" data-update-install="' + escAttr(id) + '"' +
        (localBusy || busy ? ' disabled' : '') + '>' + esc(busyLabel) + '</button>';
    } else if (busy) {
      btn = '<button type="button" class="btn btn-soft btn-sm" disabled>Установка…</button>';
    }
    const details = (note ? '<p class="upd-note">' + esc(note) + '</p>' : '') +
      (err ? '<div class="field-error" role="alert">' + esc(err) + '</div>' : '') + cl;
    return '<div class="upd-item" data-status="' + escAttr(status) + '" data-upd-id="' + escAttr(id) + '">' +
      '<div class="upd-main">' +
        '<div class="upd-name-row"><span class="upd-num" aria-hidden="true">' + (idx + 1) + '</span>' +
          '<b>' + esc(updateModuleTitle(m)) + '</b>' +
          '<span class="upd-kind">' + esc(updateModuleKindLabel(m.kind)) + '</span>' +
          '<span class="upd-status" data-status="' + escAttr(status) + '">' + esc(updateStatusLabel(status)) + '</span></div>' +
        '<div class="upd-versions">' + updateVersionsHtml(m) + (size ? '<span class="upd-size">' + esc(size) + '</span>' : '') + '</div>' +
      '</div>' +
      '<div class="upd-action">' + btn + '</div>' +
      (details ? '<div class="upd-details">' + details + '</div>' : '') +
    '</div>';
  }
  function updatesBodyHtml(variant) {
    const u = updatesData();
    const list = u.modules;
    const checking = !!u.checking || !!state.updCheckBusy;
    const queued = Number(u.queued) || 0;
    const busy = !!u.busy || !!state.updBusyId || queued > 0;
    const availableInstallable = list.filter(function (m) { return m && m.available && m.installable && m.status !== 'done'; });
    const installAllDisabled = checking || busy || !!state.updInstallAllBusy || availableInstallable.length === 0;
    let html = '<div class="upd-toolbar">' +
      '<div class="upd-toolbar-copy">' +
        '<span class="upd-source">Источник: <a href="' + escAttr(String(u.source_url || '#')) + '" target="_blank" rel="noopener noreferrer">' + esc(String(u.source_title || 'GitHub Releases')) + ' ↗</a></span>' +
        '<span class="upd-checked">' + (checking ? 'Проверяем обновления…' : (u.checked_at ? 'Проверено в ' + esc(shortTime(u.checked_at) || String(u.checked_at)) : 'Проверка ещё не выполнялась')) + '</span>' +
      '</div>' +
      '<div class="upd-toolbar-actions">' +
        (variant === 'advanced'
          ? '<div class="upd-channel"><span class="simple-label">Канал</span><div class="seg seg-xs" role="group" aria-label="Канал обновлений">' +
              '<button type="button" class="seg-btn' + (u.channel === 'stable' ? ' is-active' : '') + '" data-update-channel="stable" aria-pressed="' + (u.channel === 'stable' ? 'true' : 'false') + '"' + (checking || busy ? ' disabled' : '') + '>Стабильные</button>' +
              '<button type="button" class="seg-btn' + (u.channel !== 'stable' ? ' is-active' : '') + '" data-update-channel="prerelease" aria-pressed="' + (u.channel !== 'stable' ? 'true' : 'false') + '"' + (checking || busy ? ' disabled' : '') + '>Пре-релизы</button>' +
            '</div></div>'
          : '') +
        ((variant === 'advanced' || availableInstallable.length > 0)
          ? '<button type="button" class="btn btn-primary btn-sm" data-update-install-all' + (installAllDisabled ? ' disabled' : '') + '>' + (state.updInstallAllBusy ? 'Запуск…' : 'Обновить всё') + '</button>'
          : '') +
        '<button type="button" class="btn btn-soft btn-sm" data-update-check' + (checking || busy ? ' disabled' : '') + '>' + (checking ? 'Проверяем…' : 'Проверить обновления') + '</button>' +
      '</div>' +
    '</div>';
    const sec = (u.security && typeof u.security === 'object') ? u.security : {};
    const pinReq = sec.pin_required === true;
    if (variant !== 'simple') {
      html += '<label class="switch-row upd-auto"><span class="switch"><input type="checkbox" data-app-toggle="auto_update"' +
        (u.auto_update ? ' checked' : '') + '><span class="switch-track"></span></span>' +
        '<span class="switch-copy"><b>Автоматически устанавливать обновления</b><small>По умолчанию выключено. Проверка новых версий идёт при запуске и раз в 6 часов, а при наличии обновлений появляется уведомление. Если включить, приложение само установит обновления установленных компонентов (с подтверждением PIN, если он включён). Подпись, SHA-256 и Windows Defender проверяются автоматически.</small></span></label>';
      html += '<label class="switch-row upd-auto"><span class="switch"><input type="checkbox" data-app-toggle="update_pin_required"' +
        (pinReq ? ' checked' : '') + '><span class="switch-track"></span></span>' +
        '<span class="switch-copy"><b>Требовать PIN перед установкой обновлений</b><small>По умолчанию выключено — выбор за пользователем. Если включить, перед скачиванием обновления откроется отдельное подписанное окно с 4 окошками для PIN-кода (при успехе они подсвечиваются зелёным). Проверка через Windows Hello (PIN Windows) — в планах.</small></span></label>';
      html += '<label class="switch-row upd-auto"><span class="switch"><input type="checkbox" data-app-toggle="hide_pin_from_capture"' +
        (u.hide_pin_from_capture ? ' checked' : '') + '><span class="switch-track"></span></span>' +
        '<span class="switch-copy"><b>Скрывать окно PIN от записи экрана</b><small>По умолчанию выключено: окно PIN видно в скриншотах, записи и экранной лупе. В удалённом сеансе (RDP, трансляция) скрытие отключается автоматически, чтобы окно не стало невидимым и не блокировало управление.</small></span></label>';
      html += '<div class="upd-pin-status"><span class="upd-pin-dot' + (pinReq && sec.pin_configured ? ' is-on' : '') + '" aria-hidden="true"></span>' +
        '<span>PIN-код обновлений: <b>' + (!pinReq ? 'подтверждение PIN отключено (по умолчанию)' : (sec.pin_configured ? 'настроен' : 'ещё не задан — он будет создан в окне PIN при первом обновлении по кнопке')) + '</b></span></div>';
    }
    const lastRes = (u.last_result && typeof u.last_result === 'object') ? u.last_result : null;
    if (lastRes && lastRes.rolled_back) {
      const fromV = String(lastRes.from_version || '');
      const toV = String(lastRes.to_version || '');
      html += '<div class="callout callout-warn upd-rollback" role="status">' + ICON.warn + '<div><b>Предыдущее обновление отменено.</b> ' +
        (lastRes.module === 'app' ? 'Основная программа ' : '') + (fromV ? esc(fromV) + ' → ' : '') + esc(toV) + ': ' +
        esc(String(lastRes.reason || 'ошибка')) + (fromV ? '. Автоматически восстановлена версия ' + esc(fromV) + '.' : '.') + '</div></div>';
    }
    if (u.error) {
      html += '<div class="callout callout-warn upd-error" role="status">' + ICON.warn + '<div><b>Проверка не удалась.</b> ' + esc(String(u.error)) + '</div></div>';
    }
    if (list.length) {
      const summary = checking
        ? 'Проверяем релизы…'
        : (u.busy ? ('Идёт установка' + (u.busy_stage ? ': ' + u.busy_stage : '…'))
          : (queued > 0 ? ('В очереди обновлений: ' + queued)
            : (u.any_available ? (u.auto_update ? 'Есть обновления — они устанавливаются автоматически после подтверждения PIN.' : 'Доступны обновления — нажмите «Обновить всё» или установите по одному.')
              : (u.release_tag ? 'Установленные компоненты актуальны.'
                : (u.error ? 'Нет данных о релизе — проверка не удалась, подробности выше.' : 'Данные о версиях появятся после проверки.')))));
      html += '<div class="upd-summary' + (u.any_available && !checking ? ' is-available' : '') + '" role="status">' + esc(summary) + '</div>';
      if (variant === 'simple') {
        const openAttr = (u.busy || queued > 0) ? ' open' : '';
        html += '<details class="upd-simple-more"' + openAttr + '><summary>Все компоненты (' + list.length + ')</summary>' +
          '<div class="upd-list">' + list.map(function (m, i) { return updateModuleRowHtml(m, i, true); }).join('') + '</div></details>';
      } else {
        html += '<div class="upd-list">' + list.map(function (m, i) { return updateModuleRowHtml(m, i, false); }).join('') + '</div>';
      }
    } else {
      html += '<div class="ext-empty">Проверяем версии… Если список не появился, нажмите «Проверить обновления».</div>';
    }
    if (variant !== 'simple') {
      html += '<details class="upd-foot"><summary>Как проверяются обновления и что при ошибке</summary><p class="hint">Обновления принимаются только с GitHub Releases по HTTPS. Проверка новых версий идёт при запуске и раз в 6 часов (при наличии обновлений появляется уведомление); скачивание и установка — только по кнопке или при включённом тумблере автоустановки. Манифест подписан RSA-3072, файлы сверяются по размеру и SHA-256 и проверяются Windows Defender; при включённом PIN без подтверждения ничего не скачивается. Кнопка «Обновить всё» ставит обновления по очереди: расширения и драйвер, основная программа — последней (MSI перезапускает приложение). Расширение ставится в папку пользователя, драйвер HID — только если он уже установлен (pnputil с запросом UAC). Авто-восстановление: расширение при ошибке запуска/проверки автоматически откатывается на прошлую версию; основная программа перед установкой сохраняет резервную копию и, если MSI завершился ошибкой или новая версия не подтвердила запуск, сама возвращает прежние файлы и перезапускается.</p></details>';
    }
    return html;
  }
  function updatesUiSig(variant) {
    return JSON.stringify([updatesData(), state.updCheckBusy, state.updBusyId, state.updInstallAllBusy,
      variant === 'advanced' ? ((state.config && state.config.app) || {}).update_channel : null]);
  }
  function refreshUpdatesDom(force) {
    [['sys-updates-body', 'advanced'], ['simple-updates-body', 'simple']].forEach(function (pair) {
      const host = $('#' + pair[0]); if (!host) return;
      const sig = updatesUiSig(pair[1]);
      if (!force && host.dataset.sig === sig) return;
      host.dataset.sig = sig;
      host.innerHTML = updatesBodyHtml(pair[1]);
    });
  }
  function applyUpdatesData(u) {
    if (!u || typeof u !== 'object') return;
    const sig = JSON.stringify(u);
    if (sig === state._updSig) return;
    state._updSig = sig;
    state.updates = u;
    refreshUpdatesDom(false);
    refreshDriverCard();
    renderBanners();
  }
  async function requestUpdatesCheck() {
    if (state.updCheckBusy || state.sessionExpired) return;
    state.updCheckBusy = true;
    refreshUpdatesDom(true);
    try {
      await api('/api/updates/check', { method: 'POST', body: {} });
      const started = Date.now();
      let sawChecking = false;
      while (Date.now() - started < 20000) {
        await new Promise(function (resolve) { setTimeout(resolve, 350); });
        if (state.sessionExpired) break;
        const resp = await api('/api/updates');
        const u = resp && resp.updates ? resp.updates : null;
        if (!u) continue;
        applyUpdatesData(u);
        if (u.checking) sawChecking = true;
        if (!u.checking && (sawChecking || Date.now() - started > 1200)) break;
      }
      const fin = updatesData();
      if (fin.error) makeToast('Не удалось проверить обновления: ' + fin.error, 'error', 7000);
      else if (fin.any_available) makeToast('Есть обновления — проверьте список', 'info', 3500);
      else makeToast('Обновления проверены: установленные компоненты актуальны', 'success', 2800);
    } catch (err) {
      if (!err.unauthorized) makeToast('Не удалось проверить обновления: ' + err.message, 'error', 6500);
    }
    state.updCheckBusy = false;
    refreshUpdatesDom(true);
  }
  async function installUpdate(id) {
    if (!id || state.updBusyId || state.updInstallAllBusy || state.sessionExpired) return;
    const mod = (updatesData().modules || []).find(function (m) { return m.id === id; });
    if (!mod || !mod.installable) return;
    state.updBusyId = id;
    refreshUpdatesDom(true);
    try {
      const resp = await api('/api/updates/install', { method: 'POST', body: { id: id } });
      if (resp && resp.updates) applyUpdatesData(resp.updates);
      if (id === 'app') makeToast('Установщик обновления запускается: программа закроется, установит новую версию и перезапустится.', 'info', 9000);
      else makeToast('Установка запущена: ' + updateModuleTitle(mod), 'info', 3200);
    } catch (err) {
      if (!err.unauthorized) makeToast('Не удалось запустить обновление: ' + err.message, 'error', 6500);
    }
    state.updBusyId = '';
    refreshUpdatesDom(true);
  }
  async function installAllUpdates() {
    if (state.updInstallAllBusy || state.updBusyId || state.sessionExpired) return;
    const avail = (updatesData().modules || []).filter(function (m) { return m && m.available && m.installable && m.status !== 'done'; });
    if (!avail.length) return;
    state.updInstallAllBusy = true;
    refreshUpdatesDom(true);
    try {
      const resp = await api('/api/updates/install-all', { method: 'POST', body: {} });
      if (resp && resp.updates) applyUpdatesData(resp.updates);
      const q = (resp && Array.isArray(resp.queued)) ? resp.queued : [];
      makeToast('Запущено обновление всех компонентов' + (q.length > 1 ? ' (' + q.length + ')' : ''), 'info', 3600);
    } catch (err) {
      if (!err.unauthorized) makeToast('Не удалось запустить обновление всех компонентов: ' + err.message, 'error', 6500);
    }
    state.updInstallAllBusy = false;
    refreshUpdatesDom(true);
  }
  async function setUpdateChannel(ch) {
    if (!state.config || state.sessionExpired) return;
    const v = ch === 'stable' ? 'stable' : 'prerelease';
    const a = appCfgMut();
    if ((a.update_channel === 'stable' ? 'stable' : 'prerelease') === v) return;
    a.update_channel = v;
    refreshUpdatesDom(true);
    scheduleSave();
    await flushSaveNow();
    await requestUpdatesCheck();
  }
  function handleUpdateControlClick(e) {
    const instAll = e.target.closest('[data-update-install-all]');
    if (instAll) { if (!instAll.disabled) installAllUpdates(); return true; }
    const check = e.target.closest('[data-update-check]');
    if (check) { if (!check.disabled) requestUpdatesCheck(); return true; }
    const inst = e.target.closest('[data-update-install]');
    if (inst) { if (!inst.disabled) installUpdate(inst.dataset.updateInstall); return true; }
    const ch = e.target.closest('[data-update-channel]');
    if (ch) { if (!ch.disabled) setUpdateChannel(ch.dataset.updateChannel); return true; }
    return false;
  }

  // ---- mode switch with the "curtain" transition (two halves close, UI
  // changes under them, then they open again; CSS transforms only) ----
  function scrollToAfterSwitch(sel) {
    if (!sel) return;
    setTimeout(function () {
      const el = document.querySelector(sel);
      if (!el) return;
      try { el.scrollIntoView({ behavior: prefersReducedMotion() ? 'auto' : 'smooth', block: 'start' }); }
      catch (_) { try { el.scrollIntoView(); } catch (__) { /* ignore */ } }
    }, 60);
  }
  function switchUiMode(next, opts) {
    opts = opts || {};
    if (!state.config || state.sessionExpired) return;
    if (next !== 'simple' && next !== 'advanced') return;
    // A click during the short curtain animation must not be lost (e.g. going
    // simple -> "Тонкая настройка" right away): remember the latest request
    // and run it as soon as the current transition settles.
    if (state.uiSwitching) { state.pendingUiSwitch = { next: next, opts: opts }; return; }
    if (uiMode() === next) {
      if (next === 'advanced' && opts.screen && opts.screen !== 'simple' && SCREENS[opts.screen]) {
        go(opts.screen, { keepScroll: false });
        scrollToAfterSwitch(opts.scrollTo);
      }
      return;
    }
    const reduce = !!(window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches);
    const curtain = $('#mode-curtain');
    const label = $('#mode-curtain-label');
    const app = $('#app');
    let target = opts.screen || (next === 'simple' ? 'simple' : (state.advScreen || 'gamepad'));
    if (next === 'advanced' && (target === 'simple' || !SCREENS[target])) target = 'gamepad';
    if (state.keyCapture) { try { cancelCapture(); } catch (_) { /* ignore */ } }
    if (state.macroRec && state.macroRec.active) { try { stopMacroRecording({ silent: true }); } catch (_) { /* ignore */ } }
    const afterReveal = function () {
      if (curtain) { curtain.hidden = true; curtain.classList.remove('is-revealing', 'is-covering'); }
      if (app) app.removeAttribute('aria-busy');
      state.uiSwitching = false;
      announceMode(next);
      const btn = document.querySelector('#ui-mode-switch [data-ui-mode="' + next + '"]');
      if (btn) { try { btn.focus({ preventScroll: true }); } catch (_) { /* ignore */ } }
      const pending = state.pendingUiSwitch;
      state.pendingUiSwitch = null;
      if (pending) {
        setTimeout(function () { switchUiMode(pending.next, pending.opts); }, 0);
        return;
      }
      scrollToAfterSwitch(opts.scrollTo);
    };
    const commit = function () {
      const prev = state.screen;
      if (prev !== 'simple' && prev !== 'advanced') state.advScreen = prev;
      const cfgApp = appCfgMut();
      cfgApp.ui_mode = next;
      applyUiMode();
      // Navigate while the UI is covered.
      if (next === 'simple') go('simple', { keepScroll: true });
      else go(target, { keepScroll: true });
      scheduleSave();
    };
    if (reduce || !curtain) {
      commit();
      afterReveal();
      return;
    }
    state.uiSwitching = true;
    if (app) app.setAttribute('aria-busy', 'true');
    if (label) label.textContent = next === 'simple' ? 'Простой режим' : 'Продвинутый режим';
    curtain.dataset.to = next;
    curtain.classList.remove('is-revealing', 'is-covering');
    curtain.hidden = false;
    void curtain.offsetWidth; // flush styles so the transition runs
    curtain.classList.add('is-covering');
    setTimeout(function () {
      commit();
      if (!curtain) { afterReveal(); return; }
      curtain.classList.remove('is-covering');
      curtain.classList.add('is-revealing');
      setTimeout(afterReveal, 300);
    }, 185);
  }

  // ---- 0.2.10-rc4: 12 daypart scenes, seasonal effects, Steam wallpaper ----
  function simpleEffectsSegHtml(cur) {
    return [['auto', 'Авто'], ['on', 'Вкл'], ['off', 'Выкл']].map(function (t) {
      const on = cur === t[0];
      return '<button type="button" class="seg-btn' + (on ? ' is-active' : '') + '" data-simple-effects="' + t[0] + '" aria-pressed="' + (on ? 'true' : 'false') + '">' + t[1] + '</button>';
    }).join('');
  }
  const EFFECT_THEMES = [['auto', 'Авто (по сезону)'], ['snow', 'Снег'], ['rain', 'Дождь'], ['leaves', 'Листья'], ['pollen', 'Пыльца']];
  const EFFECT_LABELS = { snow: 'Снег', rain: 'Дождь', leaves: 'Листья', pollen: 'Пыльца', none: 'Выкл' };
  function effectThemeOptionsHtml(cur) {
    return EFFECT_THEMES.map(function (t) {
      return '<option value="' + t[0] + '"' + (cur === t[0] ? ' selected' : '') + '>' + t[1] + '</option>';
    }).join('');
  }
  function normalizeEffectTheme(v) {
    return (v === 'snow' || v === 'rain' || v === 'leaves' || v === 'pollen') ? v : 'auto';
  }
  const DAYPART_LABELS = { morning: 'Утро', day: 'День', evening: 'Вечер', night: 'Ночь' };
  // 12 two-hour mini-scenes (SVG/CSS only, no external images).
  const DAYPART_SCENES = [
    { key: 'midnight', name: 'Глубокая ночь', sky: ['#070d26', '#111b45', '#24336b'], glow: '#5f7cff', orb: 'moon', orbColor: '#f7f2dc', stars: 9, clouds: 0, horizon: 'city' },
    { key: 'starlit', name: 'Звёздная ночь', sky: ['#08102c', '#142250', '#33467e'], glow: '#7b8cff', orb: 'moon', orbColor: '#f7f2dc', stars: 8, clouds: 1, horizon: 'city' },
    { key: 'predawn', name: 'Предрассветные сумерки', sky: ['#121a3d', '#3d3a74', '#c97b6b'], glow: '#ff9d7a', orb: 'moon', orbColor: '#f7f2dc', stars: 5, clouds: 2, horizon: 'hills' },
    { key: 'sunrise', name: 'Рассвет', sky: ['#2b2a5c', '#d9685b', '#ffc27a'], glow: '#ffb066', orb: 'sun', orbColor: '#ffd27a', stars: 1, clouds: 2, horizon: 'hills' },
    { key: 'morning', name: 'Утро', sky: ['#3f7ec9', '#8cc4ee', '#ffe1ad'], glow: '#fff2c2', orb: 'sun', orbColor: '#ffe08a', stars: 0, clouds: 2, horizon: 'hills' },
    { key: 'late-morning', name: 'Перед полуднем', sky: ['#2f7bd0', '#7cb6ef', '#d8efff'], glow: '#fff7d6', orb: 'sun', orbColor: '#fff0a8', stars: 0, clouds: 1, horizon: 'hills' },
    { key: 'noon', name: 'Полдень', sky: ['#1f6fd0', '#69b2f0', '#d9f1ff'], glow: '#ffffff', orb: 'sun', orbColor: '#fff6c4', stars: 0, clouds: 1, horizon: 'sea', rays: true },
    { key: 'afternoon', name: 'После полудня', sky: ['#2e71c2', '#86b8e6', '#ffe0a4'], glow: '#fff1c4', orb: 'sun', orbColor: '#ffe08a', stars: 0, clouds: 2, horizon: 'hills' },
    { key: 'golden-hour', name: 'Золотой час', sky: ['#3b3f86', '#e07a55', '#ffc76a'], glow: '#ffb35c', orb: 'sun', orbColor: '#ffd27a', stars: 0, clouds: 2, horizon: 'city' },
    { key: 'sunset', name: 'Закат', sky: ['#2b2359', '#a34c7a', '#ff8b5c'], glow: '#ff7e58', orb: 'sun', orbColor: '#ffb066', stars: 1, clouds: 2, horizon: 'hills' },
    { key: 'dusk', name: 'Сумерки', sky: ['#141a3f', '#3b3476', '#a75f83'], glow: '#ff8f9a', orb: 'moon', orbColor: '#f7f2dc', stars: 5, clouds: 1, horizon: 'city' },
    { key: 'night', name: 'Ночь', sky: ['#070c22', '#101a42', '#27356a'], glow: '#6f86ff', orb: 'moon', orbColor: '#f7f2dc', stars: 9, clouds: 0, horizon: 'city' },
  ];
  const DAYPART_STARS = [[9, 8], [18, 4], [27, 10], [36, 5], [47, 3], [58, 7], [69, 4], [81, 9], [90, 6], [14, 15], [52, 13], [74, 15], [31, 15], [64, 17]];
  function daypartInfo(d) {
    // Optional preview/QA override: `?scene=0..11` shows any 2-hour mini-scene.
    let forced = null;
    try {
      const q = new URLSearchParams(window.location.search || '').get('scene');
      if (q !== null && /^\d{1,2}$/.test(q)) forced = Math.max(0, Math.min(11, parseInt(q, 10)));
    } catch (_) { /* ignore */ }
    let h, m;
    if (forced !== null) { h = forced * 2; m = 30; }
    else { d = d || new Date(); h = d.getHours(); m = d.getMinutes(); }
    const daypart = (h >= 6 && h < 11) ? 'morning' : (h >= 11 && h < 17) ? 'day' : (h >= 17 && h < 22) ? 'evening' : 'night';
    const slot = Math.max(0, Math.min(11, Math.floor(h / 2)));
    const sc = DAYPART_SCENES[slot];
    return {
      daypart: daypart, slot: slot, label: DAYPART_LABELS[daypart],
      sceneKey: sc.key, sceneName: sc.name,
      time: (h < 10 ? '0' : '') + h + ':' + (m < 10 ? '0' : '') + m,
      hour: h + m / 60,
    };
  }
  function daypartStarsSvg(sc) {
    if (!sc.stars) return '';
    let out = '<g fill="#ffffff">';
    const n = Math.min(sc.stars, DAYPART_STARS.length);
    for (let i = 0; i < n; i++) {
      const p = DAYPART_STARS[i];
      const r = i % 3 === 0 ? '0.95' : '0.65';
      out += '<circle class="dp-star" cx="' + p[0] + '" cy="' + p[1] + '" r="' + r + '" opacity="' + (0.5 + (i % 4) * 0.12).toFixed(2) + '"/>';
    }
    return out + '</g>';
  }
  function daypartCloudsSvg(sc, slot) {
    if (!sc.clouds) return '';
    let out = '';
    for (let i = 0; i < sc.clouds; i++) {
      const x = 14 + ((i * 37 + slot * 13) % 52);
      const y = 11 + ((i * 9 + slot * 5) % 12);
      const op = sc.orb === 'moon' ? 0.20 : 0.62;
      out += '<g opacity="' + op + '" fill="#ffffff">' +
        '<ellipse cx="' + x + '" cy="' + y + '" rx="9" ry="2.6"/>' +
        '<ellipse cx="' + (x + 6) + '" cy="' + (y - 1.6) + '" rx="6" ry="2.2"/>' +
        '<ellipse cx="' + (x - 5) + '" cy="' + (y + 0.6) + '" rx="5" ry="1.8"/></g>';
    }
    return out;
  }
  function daypartHorizonSvg(sc, slot) {
    const lit = sc.orb === 'moon' || slot >= 8;
    if (sc.horizon === 'city') {
      const hs = [6, 10, 4, 12, 7, 10, 5, 13, 8, 11, 6, 9];
      let s = '<g>';
      for (let i = 0; i < hs.length; i++) {
        const x = 2 + i * 7.8;
        const h = hs[i];
        s += '<rect x="' + x.toFixed(1) + '" y="' + (46 - h) + '" width="6.6" height="' + h + '" fill="#0c1226" opacity="0.9"/>';
        if (lit) {
          for (let j = 0; j < 2; j++) {
            const wy = 46 - h + 2 + j * 3.2;
            if (wy < 45) s += '<rect x="' + (x + 1.2 + (j ? 2.6 : 0)).toFixed(1) + '" y="' + wy.toFixed(1) + '" width="1.2" height="1.2" fill="#ffd98a" opacity="0.85"/>';
          }
        }
      }
      return s + '</g>';
    }
    if (sc.horizon === 'sea') {
      return '<rect x="0" y="38" width="96" height="10" fill="#0b1a36" opacity="0.82"/>' +
        '<path d="M0 38 C18 36.6 34 39 52 37.8 C68 36.8 82 38.6 96 37.4 L96 40 L0 40 Z" fill="#12305a" opacity="0.7"/>' +
        '<path d="M16 42 H34 M42 43.5 H58 M66 42 H82" stroke="#cfe8ff" stroke-width="0.7" stroke-linecap="round" opacity="0.35"/>';
    }
    return '<path d="M0 39 C11 32 21 33 31 37 C42 40 51 30 64 33 C77 36 86 34 96 39 L96 48 L0 48 Z" fill="#0c1226" opacity="0.86"/>' +
      '<path d="M0 42 C16 38 28 40 42 42 C58 44 72 39 96 42 L96 48 L0 48 Z" fill="#080d1c" opacity="0.72"/>';
  }
  function daypartOrbSvg(sc, cx, cy, isMoon) {
    if (isMoon) {
      return '<circle cx="' + cx + '" cy="' + cy + '" r="10" fill="#dfe8ff" opacity="0.16"/>' +
        '<circle cx="' + cx + '" cy="' + cy + '" r="4.6" fill="' + sc.orbColor + '" mask="url(#dp-moonmask)"/>';
    }
    let s = '<circle cx="' + cx + '" cy="' + cy + '" r="15" fill="url(#dp-sunGlow)"/>';
    if (sc.rays) {
      for (let i = 0; i < 8; i++) {
        const ang = i * Math.PI / 4;
        s += '<line x1="' + (Number(cx) + Math.cos(ang) * 7.2).toFixed(1) + '" y1="' + (Number(cy) + Math.sin(ang) * 7.2).toFixed(1) +
          '" x2="' + (Number(cx) + Math.cos(ang) * 9.6).toFixed(1) + '" y2="' + (Number(cy) + Math.sin(ang) * 9.6).toFixed(1) +
          '" stroke="' + sc.orbColor + '" stroke-width="1" stroke-linecap="round" opacity="0.75"/>';
      }
    }
    return s + '<circle cx="' + cx + '" cy="' + cy + '" r="4.8" fill="' + sc.orbColor + '"/>';
  }
  function daypartIconSvg(info) {
    const sc = DAYPART_SCENES[info.slot] || DAYPART_SCENES[6];
    const isMoon = sc.orb === 'moon';
    let t;
    if (isMoon) {
      const hh = info.hour >= 18 ? info.hour - 18 : info.hour + 6;
      t = Math.max(0, Math.min(1, hh / 12));
    } else {
      // 18:00-20:00 lets the sun sink below the horizon instead of sticking to it.
      t = Math.max(0, Math.min(1.3, (info.hour - 6) / 12));
    }
    const a = Math.PI * (1 - t);
    const cx = (48 + 36 * Math.cos(a)).toFixed(1);
    const cy = (34 - 23 * Math.sin(a)).toFixed(1);
    const moonMask = isMoon
      ? '<mask id="dp-moonmask"><rect width="96" height="48" fill="#fff"/><circle cx="' + (Number(cx) + 2).toFixed(1) + '" cy="' + (Number(cy) - 1.2).toFixed(1) + '" r="4.1" fill="#000"/></mask>'
      : '';
    return '<svg viewBox="0 0 96 48" width="96" height="48" class="daypart-scene" data-scene="' + sc.key + '" data-scene-index="' + info.slot + '" fill="none" aria-hidden="true">' +
      '<defs>' +
        '<clipPath id="dp-win"><rect x="0.5" y="0.5" width="95" height="47" rx="10"/></clipPath>' +
        '<linearGradient id="dp-sky" x1="0" y1="0" x2="0" y2="1">' +
          '<stop offset="0" stop-color="' + sc.sky[0] + '"/><stop offset="0.58" stop-color="' + sc.sky[1] + '"/><stop offset="1" stop-color="' + sc.sky[2] + '"/>' +
        '</linearGradient>' +
        '<radialGradient id="dp-sunGlow"><stop offset="0" stop-color="' + sc.glow + '" stop-opacity="0.72"/><stop offset="0.55" stop-color="' + sc.glow + '" stop-opacity="0.25"/><stop offset="1" stop-color="' + sc.glow + '" stop-opacity="0"/></radialGradient>' +
        moonMask +
      '</defs>' +
      '<g clip-path="url(#dp-win)">' +
        '<rect width="96" height="48" fill="url(#dp-sky)"/>' +
        '<ellipse cx="48" cy="40" rx="46" ry="16" fill="' + sc.glow + '" opacity="0.24"/>' +
        daypartStarsSvg(sc) +
        daypartOrbSvg(sc, cx, cy, isMoon) +
        daypartCloudsSvg(sc, info.slot) +
        daypartHorizonSvg(sc, info.slot) +
      '</g>' +
      '<rect x="0.6" y="0.6" width="94.8" height="46.8" rx="10" stroke="currentColor" stroke-opacity="0.4" stroke-width="1.2"/>' +
      '<path d="M14 3.6 H82" stroke="#ffffff" stroke-opacity="0.18" stroke-width="1" stroke-linecap="round"/>' +
    '</svg>';
  }
  function renderDaypartChip() {
    const info = daypartInfo();
    const root = document.documentElement;
    root.dataset.daypart = info.daypart;
    root.dataset.slot = String(info.slot);
    root.dataset.scene = info.sceneKey;
    const chip = $('#hdr-daypart');
    if (chip) {
      chip.dataset.daypart = info.daypart;
      chip.dataset.slot = String(info.slot);
      chip.dataset.scene = info.sceneKey;
      // Localized tooltip/accessible name: the visible text label was removed in
      // 0.2.11 (the enlarged scene itself carries the time-of-day meaning). Both
      // attributes use the "За окном: …" form so the i18n pattern translates them.
      const outside = 'За окном: ' + info.label.toLowerCase() + ' · ' + info.time + ' · ' + info.sceneName;
      chip.title = outside;
      chip.setAttribute('aria-label', outside);
    }
    const icon = $('#hdr-daypart-icon');
    if (icon) icon.innerHTML = daypartIconSvg(info);
    updateEffectsNotes();
  }
  function updateDaypart() {
    renderDaypartChip();
    if (!state._daypartTimer) state._daypartTimer = setInterval(renderDaypartChip, 60000);
  }

  // ---- 0.2.10-rc9.7 / 0.2.11: unified phosphor 7-segment digital clock ----
  // Shown as a compact chip in the header and as a card on the Home screen.
  // Digits are real CSS 7-segment cells (no external assets, no fonts, no
  // network); every palette shares the lean phosphor style, `clock_lean`
  // switches Straight | Lean, and `clock_colors` overrides single markers.
  const CLOCK_SEGMENTS = {
    '0': 'abcdef', '1': 'bc', '2': 'abdeg', '3': 'abcdg', '4': 'bcfg',
    '5': 'acdfg', '6': 'acdefg', '7': 'abc', '8': 'abcdefg', '9': 'abcdfg'
  };
  const CLOCK_PALETTES = ['auto', 'silver', 'green', 'neon', 'amber', 'ice', 'red', 'violet', 'sunset', 'aurora'];
  const CLOCK_PALETTE_OPTIONS = [
    ['auto', 'Авто: серебро ночью, зелёный днём'],
    ['silver', 'Серебро'],
    ['green', 'Зелёный (ретро)'],
    ['neon', 'Неоновый фосфор'],
    ['amber', 'Янтарный'],
    ['ice', 'Ледяной'],
    ['red', 'Красный'],
    ['violet', 'Ультрафиолет'],
    ['sunset', 'Закат'],
    ['aurora', 'Аврора']
  ];
  const CLOCK_COLOR_KEYS = ['d0', 'd1', 'd2', 'd3', 'd4', 'd5', 'separators', 'day', 'date'];
  const CLOCK_COLOR_MARKERS = [
    ['d0', 'Часы · 1-я'], ['d1', 'Часы · 2-я'],
    ['d2', 'Минуты · 1-я'], ['d3', 'Минуты · 2-я'],
    ['d4', 'Секунды · 1-я'], ['d5', 'Секунды · 2-я'],
    ['separators', 'Двоеточия'], ['day', 'День недели'], ['date', 'Дата']
  ];
  const CLOCK_COLOR_VARS = {
    d0: '--ck-u0', d1: '--ck-u1', d2: '--ck-u2', d3: '--ck-u3', d4: '--ck-u4', d5: '--ck-u5',
    separators: '--ck-usep', day: '--ck-uday', date: '--ck-udate'
  };
  // `markers` holds built-in multi-colour presets (saved signature schemes).
  // violet = approved pink-hours / violet-minutes / cyan-seconds combination;
  // sunset is tuned for the dark theme, aurora for the light theme.
  const CLOCK_PALETTE_COLORS = {
    silver: { digit: '#edf3fd', ink: '#dde8fa', inkSoft: '#94a6c2' },
    green: { digit: '#8dffae', ink: '#c4ffda', inkSoft: '#6fbf92' },
    neon: { digit: '#7dffa8', ink: '#9dffbe', inkSoft: '#57d989' },
    amber: { digit: '#ffc66d', ink: '#ffe1a4', inkSoft: '#d1a05b' },
    ice: { digit: '#8cecff', ink: '#d5faff', inkSoft: '#78bfd3' },
    red: { digit: '#ff7373', ink: '#ffb3b3', inkSoft: '#d67b7b' },
    violet: {
      digit: '#c9a2ff', ink: '#e2d0ff', inkSoft: '#a78bdb',
      markers: {
        d0: '#ff7ad9', d1: '#ff7ad9', d2: '#c9a2ff', d3: '#c9a2ff', d4: '#7be7ff', d5: '#7be7ff',
        separators: '#e2d0ff', day: '#ffd1f3', date: '#9fe8ff'
      }
    },
    sunset: {
      digit: '#ff8f5c', ink: '#ffe0d2', inkSoft: '#f2a58e',
      markers: {
        d0: '#ff8f5c', d1: '#ff8f5c', d2: '#ff5f9e', d3: '#ff5f9e', d4: '#ffd166', d5: '#ffd166',
        separators: '#ffb38a', day: '#ffe0d2', date: '#ffc37a'
      }
    },
    aurora: {
      digit: '#5eead4', ink: '#d7fff8', inkSoft: '#7fd8d0',
      markers: {
        d0: '#5eead4', d1: '#5eead4', d2: '#38bdf8', d3: '#38bdf8', d4: '#a78bfa', d5: '#a78bfa',
        separators: '#99f6e4', day: '#d7fff8', date: '#7dd3fc'
      }
    }
  };
  const CLOCK_WEEKDAYS = {
    ru: {
      short: ['вс', 'пн', 'вт', 'ср', 'чт', 'пт', 'сб'],
      long: ['воскресенье', 'понедельник', 'вторник', 'среда', 'четверг', 'пятница', 'суббота']
    },
    en: {
      short: ['SUN', 'MON', 'TUE', 'WED', 'THU', 'FRI', 'SAT'],
      long: ['Sunday', 'Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday']
    }
  };
  const CLOCK_MONTHS = {
    ru: ['января', 'февраля', 'марта', 'апреля', 'мая', 'июня', 'июля', 'августа', 'сентября', 'октября', 'ноября', 'декабря'],
    en: ['January', 'February', 'March', 'April', 'May', 'June', 'July', 'August', 'September', 'October', 'November', 'December']
  };
  const CLOCK_PALETTE_NOTES = {
    ru: {
      'auto:dark': 'Сейчас: чистое серебро — ночная тема.',
      'auto:light': 'Сейчас: зелёный отлив — дневная тема.',
      silver: 'Сейчас: чистое серебро и сталь.',
      green: 'Сейчас: зелёный (ретро).',
      neon: 'Сейчас: неоновый фосфор — время слева, день и дата справа.',
      amber: 'Сейчас: янтарный.',
      ice: 'Сейчас: ледяной.',
      red: 'Сейчас: красный.',
      violet: 'Сейчас: ультрафиолет — авторская гамма: розовые часы, фиолетовые минуты, циан-секунды.',
      sunset: 'Сейчас: закат — тёплая гамма для тёмной темы.',
      aurora: 'Сейчас: аврора — прохладная гамма для светлой темы.'
    },
    en: {
      'auto:dark': 'Now: pure silver — night theme.',
      'auto:light': 'Now: green tint — day theme.',
      silver: 'Now: pure silver and steel.',
      green: 'Now: green (retro).',
      neon: 'Now: neon phosphor — time left, weekday and date right.',
      amber: 'Now: amber.',
      ice: 'Now: ice.',
      red: 'Now: red.',
      violet: 'Now: ultraviolet — signature palette: pink hours, violet minutes, cyan seconds.',
      sunset: 'Now: sunset — warm palette for the dark theme.',
      aurora: 'Now: aurora — cool palette for the light theme.'
    }
  };
  function normalizeClockPalette(v) {
    return (v !== 'auto' && CLOCK_PALETTES.indexOf(v) !== -1) ? v : 'auto';
  }
  function clockPaletteSetting() {
    return normalizeClockPalette(state.config && state.config.app && state.config.app.clock_palette);
  }
  function resolvedClockPalette(setting, theme) {
    const pref = normalizeClockPalette(setting);
    if (pref !== 'auto') return pref;
    return theme === 'light' ? 'green' : 'silver';
  }
  function clockLeanSetting() {
    const a = state.config && state.config.app;
    return !a || a.clock_lean !== false;
  }
  function clockHexColor(v) {
    const s = String(v == null ? '' : v).trim().toLowerCase();
    return /^#[0-9a-f]{6}$/.test(s) ? s : '';
  }
  function emptyClockColors() {
    const out = {};
    CLOCK_COLOR_KEYS.forEach(function (key) { out[key] = ''; });
    return out;
  }
  function normalizeClockColors(v) {
    const out = emptyClockColors();
    if (v && typeof v === 'object') {
      CLOCK_COLOR_KEYS.forEach(function (key) {
        const hex = clockHexColor(v[key]);
        if (hex) out[key] = hex;
      });
    }
    return out;
  }
  function clockColorsSetting() {
    return normalizeClockColors(state.config && state.config.app && state.config.app.clock_colors);
  }
  function clockPaletteMeta(resolved) {
    return CLOCK_PALETTE_COLORS[resolved] || CLOCK_PALETTE_COLORS.silver;
  }
  function clockDefaultColor(resolved, key) {
    const meta = clockPaletteMeta(resolved);
    if (meta.markers && clockHexColor(meta.markers[key])) return meta.markers[key];
    if (key === 'day') return meta.ink;
    if (key === 'date') return meta.inkSoft;
    return meta.digit;
  }
  function clockPaletteOptionsHtml(cur) {
    const sel = normalizeClockPalette(cur);
    return CLOCK_PALETTE_OPTIONS.map(function (o) {
      return '<option value="' + o[0] + '"' + (sel === o[0] ? ' selected' : '') + '>' + o[1] + '</option>';
    }).join('');
  }
  function clockPaletteNoteText(setting, resolved, theme) {
    const table = CLOCK_PALETTE_NOTES[uiLang() === 'en' ? 'en' : 'ru'];
    if (setting === 'auto') return table['auto:' + (theme === 'light' ? 'light' : 'dark')];
    return table[resolved] || table.silver;
  }
  function initialClockPaletteNote() {
    const pref = clockPaletteSetting();
    const theme = document.documentElement.dataset.theme === 'light' ? 'light' : 'dark';
    return clockPaletteNoteText(pref, resolvedClockPalette(pref, theme), theme);
  }
  function updateClockPaletteNote(setting, resolved, theme) {
    const text = clockPaletteNoteText(setting, resolved, theme);
    const a = $('#simple-clock-palette-note');
    if (a && a.textContent !== text) a.textContent = text;
    const b = $('#sys-clock-palette-note');
    if (b && b.textContent !== text) b.textContent = text;
  }
  function clockControlsHtml(scope, app) {
    const isSimple = scope === 'simple';
    const selId = isSimple ? 'simple-clock-palette' : 'sys-clock-palette';
    const selHooks = isSimple ? ' data-simple-clock-palette="1"' : ' data-app-select="clock_palette"';
    const noteId = isSimple ? 'simple-clock-palette-note' : 'sys-clock-palette-note';
    const markers = CLOCK_COLOR_MARKERS.map(function (m) {
      return '<label class="clock-color-item"><span>' + m[1] + '</span>' +
        '<input type="color" data-clock-color="' + m[0] + '" aria-label="' + m[1] + '" value="#edf3fd"></label>';
    }).join('');
    const colorsInner =
        '<div class="clock-color-all-row">' +
          '<label class="clock-color-all-label" for="' + scope + '-clock-color-all"><span>Цвет для всех элементов</span>' +
            '<input type="color" id="' + scope + '-clock-color-all" data-clock-color-all aria-label="Цвет для всех элементов" value="#edf3fd"></label>' +
          '<button type="button" class="btn btn-soft btn-sm" data-clock-apply-all>Применить ко всему</button>' +
          '<button type="button" class="btn btn-ghost btn-sm" data-clock-reset-colors>Сбросить цвета</button>' +
        '</div>' +
        '<div class="clock-color-grid">' + markers + '</div>' +
        '<span class="hint">Каждый маркер можно окрасить отдельно; «Применить ко всему» задаёт один цвет для всех цифр, двоеточий, дня и даты. Смена гаммы сбрасывает индивидуальные цвета.</span>';
    // 0.2.11-beta.3 UX: in Simple the per-marker colours fold behind a summary so
    // the home screen stays compact; Settings -> Appearance keeps them open.
    const colorsPanel = '<div class="clock-colors-panel">' + (isSimple
      ? '<details class="clock-colors-fold"><summary class="clock-colors-title">Цвета цифр и надписей</summary>' + colorsInner + '</details>'
      : '<div class="clock-colors-title">Цвета цифр и надписей</div>' + colorsInner) + '</div>';
    return '<div class="clock-controls" data-clock-controls="' + scope + '">' +
      '<div class="clock-tuning-row">' +
        '<label class="mini-field clock-palette-field" for="' + selId + '"><span>Цветовая гамма часов</span>' +
          '<select class="select" id="' + selId + '"' + selHooks + ' data-clock-palette-select="1" aria-label="Цветовая гамма часов">' + clockPaletteOptionsHtml(app.clock_palette) + '</select></label>' +
        '<div class="mini-field clock-lean-field"><span>Наклон цифр</span>' +
          '<div class="seg clock-lean-seg" role="group" aria-label="Наклон цифр">' +
            '<button type="button" class="seg-btn" data-clock-lean="straight" aria-pressed="false">Прямой</button>' +
            '<button type="button" class="seg-btn" data-clock-lean="lean" aria-pressed="true">Наклонный</button>' +
          '</div>' +
        '</div>' +
      '</div>' +
      '<span class="hint clock-palette-note" id="' + noteId + '">' + initialClockPaletteNote() + '</span>' +
      colorsPanel +
    '</div>';
  }
  function updateClockControlsDom(pref, resolved, colors, lean) {
    $$('[data-clock-palette-select]').forEach(function (sel) {
      if (sel.value !== pref) sel.value = pref;
    });
    const leanKey = lean ? 'lean' : 'straight';
    $$('button[data-clock-lean]').forEach(function (btn) {
      const on = btn.dataset.clockLean === leanKey;
      btn.classList.toggle('is-active', on);
      btn.setAttribute('aria-pressed', on ? 'true' : 'false');
    });
    $$('[data-clock-color]').forEach(function (inp) {
      const key = inp.dataset.clockColor;
      if (CLOCK_COLOR_KEYS.indexOf(key) < 0) return;
      const val = colors[key] || clockDefaultColor(resolved, key);
      if (inp.value.toLowerCase() !== val) inp.value = val;
      inp.dataset.clockSource = colors[key] ? 'custom' : 'palette';
      const title = colors[key] ? 'Свой цвет' : 'Цвет гаммы';
      if (inp.title !== title) inp.title = title;
    });
    $$('[data-clock-color-all]').forEach(function (inp) {
      const val = clockHexColor(state.clockAllColor) || colors.d0 || clockDefaultColor(resolved, 'd0');
      if (inp.value.toLowerCase() !== val) inp.value = val;
    });
  }
  function applyClockPalette() {
    const pref = clockPaletteSetting();
    const theme = document.documentElement.dataset.theme === 'light' ? 'light' : 'dark';
    const resolved = resolvedClockPalette(pref, theme);
    const lean = clockLeanSetting();
    const leanKey = lean ? 'lean' : 'straight';
    const colors = clockColorsSetting();
    const root = document.documentElement;
    if (root.dataset.clockPref !== pref) root.dataset.clockPref = pref;
    if (root.dataset.clockPalette !== resolved) root.dataset.clockPalette = resolved;
    if (root.dataset.clockLean !== leanKey) root.dataset.clockLean = leanKey;
    $$('.dsm-clock').forEach(function (el) {
      if (el.dataset.clockPalette !== resolved) el.dataset.clockPalette = resolved;
      if (el.dataset.clockPref !== pref) el.dataset.clockPref = pref;
      if (el.dataset.clockLean !== leanKey) el.dataset.clockLean = leanKey;
      CLOCK_COLOR_KEYS.forEach(function (key) {
        // Built-in multi-colour presets (violet/sunset/aurora) resolve their
        // marker colours here; explicit clock_colors overrides win.
        const hex = colors[key] || clockDefaultColor(resolved, key);
        if (el.style.getPropertyValue(CLOCK_COLOR_VARS[key]).toLowerCase() !== hex) {
          el.style.setProperty(CLOCK_COLOR_VARS[key], hex);
        }
      });
    });
    updateClockPaletteNote(pref, resolved, theme);
    updateClockControlsDom(pref, resolved, colors, lean);
    return resolved;
  }
  function resetClockCustomColors(app) {
    if (app) app.clock_colors = emptyClockColors();
    state.clockAllColor = '';
  }
  function setClockPaletteValue(value) {
    if (!state.config) return;
    const app = appCfgMut();
    app.clock_palette = normalizeClockPalette(value);
    resetClockCustomColors(app);
    applyClockPalette();
    updateClock(true);
    scheduleSave();
  }
  function setClockLean(lean) {
    if (!state.config) return;
    const app = appCfgMut();
    const next = !!lean;
    if ((app.clock_lean !== false) === next) { applyClockPalette(); return; }
    app.clock_lean = next;
    applyClockPalette();
    scheduleSave();
  }
  function setClockMarkerColor(key, raw) {
    if (!state.config || CLOCK_COLOR_KEYS.indexOf(key) < 0) return;
    const hex = clockHexColor(raw);
    if (!hex) return;
    const app = appCfgMut();
    const colors = normalizeClockColors(app.clock_colors);
    colors[key] = hex;
    app.clock_colors = colors;
    applyClockPalette();
    scheduleSave();
  }
  function applyClockColorAll() {
    if (!state.config) return;
    const pref = clockPaletteSetting();
    const theme = document.documentElement.dataset.theme === 'light' ? 'light' : 'dark';
    const resolved = resolvedClockPalette(pref, theme);
    let hex = clockHexColor(state.clockAllColor);
    if (!hex) {
      const allInputs = $$('[data-clock-color-all]');
      hex = (allInputs[0] && clockHexColor(allInputs[0].value)) || clockDefaultColor(resolved, 'd0');
    }
    const colors = emptyClockColors();
    CLOCK_COLOR_KEYS.forEach(function (key) { colors[key] = hex; });
    const app = appCfgMut();
    app.clock_colors = colors;
    state.clockAllColor = hex;
    applyClockPalette();
    scheduleSave();
  }
  function resetClockColors() {
    if (!state.config) return;
    const app = appCfgMut();
    resetClockCustomColors(app);
    applyClockPalette();
    scheduleSave();
  }
  function onClockControlClick(e) {
    if (!e.target || !e.target.closest || !state.config) return;
    const leanBtn = e.target.closest('button[data-clock-lean]');
    if (leanBtn) { setClockLean(leanBtn.dataset.clockLean === 'lean'); return; }
    if (e.target.closest('[data-clock-apply-all]')) { applyClockColorAll(); return; }
    if (e.target.closest('[data-clock-reset-colors]')) { resetClockColors(); }
  }
  function onClockColorInput(e) {
    const el = e.target;
    if (!el || !el.matches || !state.config) return;
    if (el.matches('[data-clock-color-all]')) {
      state.clockAllColor = clockHexColor(el.value);
      return;
    }
    if (el.matches('[data-clock-color]')) setClockMarkerColor(el.dataset.clockColor, el.value);
  }
  function clockEnsureDigits(root) {
    const host = root.querySelector('[data-clock-digits]');
    if (!host || host.dataset.clockReady === '1') return host;
    const segNames = ['a', 'b', 'c', 'd', 'e', 'f', 'g'];
    let html = '';
    for (let i = 0; i < 6; i++) {
      if (i === 2 || i === 4) html += '<span class="ck-colon" aria-hidden="true"><i></i><i></i></span>';
      html += '<span class="ck-digit' + (i >= 4 ? ' is-seconds' : '') + '" data-ck-digit="' + i + '">' +
        segNames.map(function (s) { return '<i class="ck-seg" data-seg="' + s + '"></i>'; }).join('') + '</span>';
    }
    host.innerHTML = html;
    host.dataset.clockReady = '1';
    host.setAttribute('aria-hidden', 'true');
    return host;
  }
  function clockSetElText(el, text) {
    if (el && el.textContent !== text) el.textContent = text;
  }
  function clockPad2(n) { return n < 10 ? '0' + n : String(n); }
  function updateClock(force) {
    if (!force && document.hidden) return;
    const now = new Date();
    const hh = clockPad2(now.getHours()), mm = clockPad2(now.getMinutes()), ss = clockPad2(now.getSeconds());
    const digits = hh + mm + ss;
    const lang = uiLang() === 'en' ? 'en' : 'ru';
    const wd = CLOCK_WEEKDAYS[lang], mo = CLOCK_MONTHS[lang];
    const dayShort = wd.short[now.getDay()];
    const dayLong = wd.long[now.getDay()];
    const dateShort = clockPad2(now.getDate()) + '.' + clockPad2(now.getMonth() + 1);
    const dateLong = now.getDate() + ' ' + mo[now.getMonth()] + ' ' + now.getFullYear();
    const full = hh + ':' + mm + ':' + ss;
    const aria = lang === 'en'
      ? ('Clock: ' + full + ', ' + dayLong + ', ' + dateLong)
      : ('Часы: ' + full + ', ' + dayLong + ', ' + dateLong);
    $$('.dsm-clock').forEach(function (root) {
      const host = clockEnsureDigits(root);
      if (!host) return;
      if (root.dataset.clockText !== digits) {
        root.dataset.clockText = digits;
        const cells = host.querySelectorAll('.ck-digit');
        for (let i = 0; i < cells.length && i < 6; i++) {
          const on = CLOCK_SEGMENTS[digits.charAt(i)] || '';
          const segs = cells[i].children;
          for (let s = 0; s < segs.length; s++) {
            const lit = on.indexOf(segs[s].dataset.seg) >= 0;
            if (segs[s].classList.contains('is-on') !== lit) segs[s].classList.toggle('is-on', lit);
          }
        }
      }
      const isCard = root.classList.contains('dsm-clock--card');
      clockSetElText(root.querySelector('[data-clock-day]'), isCard ? dayLong : dayShort);
      clockSetElText(root.querySelector('[data-clock-date]'), isCard ? dateLong : dateShort);
      const prevAria = root.dataset.clockAria;
      if (prevAria !== aria) {
        root.dataset.clockAria = aria;
        root.setAttribute('aria-label', aria);
      }
    });
  }
  function startClock() {
    applyClockPalette();
    updateClock(true);
    if (!state._clockTimer) state._clockTimer = setInterval(function () { updateClock(false); }, 1000);
    if (!state._clockVisHooked && typeof document.addEventListener === 'function') {
      state._clockVisHooked = true;
      document.addEventListener('visibilitychange', function () { if (!document.hidden) { applyClockPalette(); updateClock(true); } });
    }
  }

  // ---- 0.2.10-rc4: seasonal canvas layer (snow / rain / leaves / pollen) ----
  const FX = { active: false, raf: 0, kind: 'none', parts: [], w: 0, h: 0 };
  const LEAF_COLORS_DARK = ['245,158,11', '234,88,12', '217,119,6', '250,204,21'];
  const LEAF_COLORS_LIGHT = ['180,83,9', '194,65,12', '161,98,7', '202,138,4'];
  function effectsSetting() {
    return (state.config && state.config.app && state.config.app.ui_effects) || 'auto';
  }
  function effectsThemeSetting() {
    return normalizeEffectTheme(state.config && state.config.app && state.config.app.ui_effect_theme);
  }
  function seasonEffectsKind(month) {
    if (month === 11 || month === 0 || month === 1) return 'snow';
    if (month >= 2 && month <= 4) return 'rain';
    if (month >= 5 && month <= 7) return 'pollen';
    return 'leaves';
  }
  function effectsKind() {
    const p = effectsSetting();
    if (p === 'off') return 'none';
    const theme = effectsThemeSetting();
    if (theme !== 'auto') return theme;
    // "Вкл" + "Авто" keeps the rc3 meaning: snow all year round.
    if (p === 'on') return 'snow';
    return seasonEffectsKind(new Date().getMonth());
  }
  function updateEffectsNotes(kind) {
    const k = kind || (prefersReducedMotion() ? 'none' : effectsKind());
    const reduced = prefersReducedMotion();
    let text;
    if (reduced) text = 'Анимация эффектов отключена системой (prefers-reduced-motion).';
    else if (k === 'none') text = 'Эффекты выключены.';
    else text = 'Сейчас: ' + (EFFECT_LABELS[k] || k).toLowerCase() + (effectsThemeSetting() === 'auto' ? ' (по сезону)' : '') + '.';
    setText($('#simple-effects-note'), text);
    setText($('#sys-effects-note'), text);
  }
  function stopFx() {
    if (FX.raf) cancelAnimationFrame(FX.raf);
    FX.raf = 0; FX.active = false; FX.kind = 'none'; FX.parts = [];
    const c = $('#fx-over');
    if (c) { const ctx = c.getContext('2d'); if (ctx) ctx.clearRect(0, 0, c.width, c.height); }
  }
  function sizeFx(canvas) {
    const dpr = Math.min(2, window.devicePixelRatio || 1);
    FX.w = window.innerWidth; FX.h = window.innerHeight;
    canvas.width = Math.floor(FX.w * dpr); canvas.height = Math.floor(FX.h * dpr);
    canvas.style.width = FX.w + 'px'; canvas.style.height = FX.h + 'px';
    const ctx = canvas.getContext('2d');
    if (ctx) ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  }
  function makeFxParticle(kind, x, y) {
    if (kind === 'rain') {
      return { x: x, y: y, len: 9 + Math.random() * 10, vy: 250 + Math.random() * 170, drift: -55 - Math.random() * 45, alpha: 0.16 + Math.random() * 0.18, w: 0.8 + Math.random() * 0.8 };
    }
    if (kind === 'leaves') {
      return { x: x, y: y, r: 4 + Math.random() * 3.2, vy: 24 + Math.random() * 28, drift: (Math.random() - 0.5) * 26, phase: Math.random() * Math.PI * 2, alpha: 0.34 + Math.random() * 0.3, spin: 0.5 + Math.random() * 1.1, rot: Math.random() * Math.PI * 2, color: Math.floor(Math.random() * 4) };
    }
    if (kind === 'pollen') {
      return { x: x, y: y, r: 1 + Math.random() * 1.6, vy: 4 + Math.random() * 10, drift: (Math.random() - 0.5) * 14, phase: Math.random() * Math.PI * 2, alpha: 0.26 + Math.random() * 0.3, pulse: 0.7 + Math.random() * 0.8 };
    }
    return { x: x, y: y, r: 2.2 + Math.random() * 3.2, vy: 10 + Math.random() * 16, drift: (Math.random() - 0.5) * 9, phase: Math.random() * Math.PI * 2, rot: Math.random() * Math.PI, spin: 0.4 + Math.random() * 0.5, alpha: 0.22 + Math.random() * 0.36 };
  }
  function seedFx(kind) {
    const n = kind === 'rain' ? 34 : kind === 'leaves' ? 16 : kind === 'pollen' ? 30 : 22;
    FX.parts = [];
    for (let i = 0; i < n; i++) FX.parts.push(makeFxParticle(kind, Math.random() * FX.w, Math.random() * FX.h));
  }
  function stepFxPart(p, dt, kind) {
    if (kind === 'rain') {
      p.y += p.vy * dt; p.x += p.drift * dt;
      if (p.y > FX.h + p.len + 8) { p.y = -p.len - Math.random() * 60; p.x = Math.random() * (FX.w + 120) - 30; }
    } else if (kind === 'leaves') {
      p.phase += dt * (0.7 + p.spin * 0.35); p.rot += p.spin * dt;
      p.y += p.vy * dt; p.x += (Math.sin(p.phase) * 20 + p.drift) * dt;
      if (p.y - p.r > FX.h + 10) { p.y = -p.r - Math.random() * 40; p.x = Math.random() * FX.w; }
      if (p.x < -20) p.x = FX.w + 14; else if (p.x > FX.w + 20) p.x = -14;
    } else if (kind === 'pollen') {
      p.phase += dt * p.pulse;
      p.y += p.vy * dt + Math.sin(p.phase) * 2.2 * dt;
      p.x += (Math.sin(p.phase * 0.7) * 11 + p.drift) * dt;
      if (p.y - 6 > FX.h) { p.y = -4 - Math.random() * 20; p.x = Math.random() * FX.w; }
      if (p.x < -10) p.x = FX.w + 8; else if (p.x > FX.w + 10) p.x = -8;
    } else {
      p.phase += dt * 0.6; p.rot = (p.rot || 0) + dt * p.spin;
      p.y += p.vy * dt; p.x += Math.sin(p.phase) * 8 * dt + p.drift * dt;
      if (p.y - p.r > FX.h) { p.y = -p.r - Math.random() * 40; p.x = Math.random() * FX.w; }
      if (p.x < -14) p.x = FX.w + 10; else if (p.x > FX.w + 14) p.x = -10;
    }
    if (p.x < -60) p.x = FX.w + 40; else if (p.x > FX.w + 60) p.x = -40;
  }
  function drawFxPart(ctx, kind, p, light) {
    if (kind === 'rain') {
      const dx = (p.drift / p.vy) * p.len;
      ctx.strokeStyle = light ? 'rgba(37,99,235,' + p.alpha.toFixed(3) + ')' : 'rgba(165,205,255,' + p.alpha.toFixed(3) + ')';
      ctx.lineWidth = p.w; ctx.lineCap = 'round';
      ctx.beginPath(); ctx.moveTo(p.x, p.y); ctx.lineTo(p.x + dx, p.y + p.len); ctx.stroke();
      return;
    }
    if (kind === 'leaves') {
      const cols = light ? LEAF_COLORS_LIGHT : LEAF_COLORS_DARK;
      ctx.save(); ctx.translate(p.x, p.y); ctx.rotate(p.rot); ctx.globalAlpha = p.alpha;
      ctx.fillStyle = 'rgb(' + cols[p.color % 4] + ')';
      ctx.beginPath();
      ctx.moveTo(0, -p.r);
      ctx.bezierCurveTo(p.r * 0.95, -p.r * 0.45, p.r * 0.95, p.r * 0.45, 0, p.r);
      ctx.bezierCurveTo(-p.r * 0.95, p.r * 0.45, -p.r * 0.95, -p.r * 0.45, 0, -p.r);
      ctx.fill();
      ctx.strokeStyle = light ? 'rgba(255,255,255,.55)' : 'rgba(255,235,190,.5)';
      ctx.lineWidth = Math.max(0.6, p.r * 0.14);
      ctx.beginPath(); ctx.moveTo(0, -p.r * 0.82); ctx.lineTo(0, p.r * 0.82); ctx.stroke();
      ctx.restore(); ctx.globalAlpha = 1;
      return;
    }
    if (kind === 'pollen') {
      const pulse = 0.65 + 0.35 * Math.sin(p.phase * 1.6);
      const a = p.alpha * pulse;
      ctx.fillStyle = light ? 'rgba(180,120,10,' + (a * 0.28).toFixed(3) + ')' : 'rgba(255,225,140,' + (a * 0.30).toFixed(3) + ')';
      ctx.beginPath(); ctx.arc(p.x, p.y, p.r * 2.8, 0, Math.PI * 2); ctx.fill();
      ctx.fillStyle = light ? 'rgba(161,98,7,' + a.toFixed(3) + ')' : 'rgba(255,236,170,' + a.toFixed(3) + ')';
      ctx.beginPath(); ctx.arc(p.x, p.y, p.r, 0, Math.PI * 2); ctx.fill();
      return;
    }
    // snow: 3-axis flake
    ctx.save(); ctx.translate(p.x, p.y); ctx.rotate(p.rot || 0);
    ctx.strokeStyle = light ? 'rgba(70,110,170,' + (p.alpha * 0.9).toFixed(3) + ')' : 'rgba(235,244,255,' + p.alpha.toFixed(3) + ')';
    ctx.lineWidth = Math.max(0.8, p.r * 0.22); ctx.lineCap = 'round';
    for (let k = 0; k < 3; k++) {
      const ang = k * Math.PI / 3;
      ctx.beginPath();
      ctx.moveTo(Math.cos(ang) * p.r, Math.sin(ang) * p.r);
      ctx.lineTo(-Math.cos(ang) * p.r, -Math.sin(ang) * p.r);
      ctx.stroke();
    }
    ctx.restore();
  }
  function onFxVisibility() {
    if (document.hidden) {
      if (FX.raf) cancelAnimationFrame(FX.raf);
      FX.raf = 0;
    } else if (FX.active && FX.kind !== 'none' && !FX.raf) {
      const c = $('#fx-over');
      if (c) { FX.active = false; startFx(c, FX.kind); }
    }
  }
  function startFx(canvas, kind) {
    if (FX.active) return;
    FX.active = true; FX.kind = kind;
    sizeFx(canvas);
    seedFx(kind);
    let last = performance.now();
    function draw(now) {
      if (!FX.active || FX.kind !== kind) return;
      if (document.hidden) { FX.raf = 0; return; }
      const dt = Math.min(0.05, Math.max(0, (now - last) / 1000));
      last = now;
      const ctx = canvas.getContext('2d');
      if (!ctx) return;
      ctx.clearRect(0, 0, FX.w, FX.h);
      const light = document.documentElement.dataset.theme === 'light';
      for (let i = 0; i < FX.parts.length; i++) {
        stepFxPart(FX.parts[i], dt, kind);
        drawFxPart(ctx, kind, FX.parts[i], light);
      }
      FX.raf = requestAnimationFrame(draw);
    }
    FX.raf = requestAnimationFrame(draw);
    document.removeEventListener('visibilitychange', onFxVisibility);
    document.addEventListener('visibilitychange', onFxVisibility);
  }
  function applyEffectsSettings() {
    const skinOn = document.body.classList.contains('has-skin');
    const kind = (prefersReducedMotion() || skinOn) ? 'none' : effectsKind();
    document.documentElement.dataset.fx = kind;
    document.documentElement.dataset.fxTheme = effectsThemeSetting();
    const canvas = $('#fx-over');
    if (kind === 'none' || !canvas) {
      stopFx();
    } else if (FX.active && FX.kind === kind) {
      sizeFx(canvas);
    } else {
      stopFx();
      startFx(canvas, kind);
    }
    syncWallpaperVisualSettings();
    updateEffectsNotes(kind);
  }

  // ---- 0.2.10-rc4: opt-in local Steam wallpaper in the lower layer ----
  async function refreshSteamWallpaper(force) {
    const enabled = !!(state.config && state.config.app && state.config.app.ui_steam_wallpaper);
    if (!enabled) {
      state.steamWallpaper = null;
      applySteamWallpaperDom();
      return;
    }
    if (state._steamBusy) return;
    if (!force && state.steamWallpaper) { applySteamWallpaperDom(); return; }
    state._steamBusy = true;
    try {
      const data = await api('/api/steam/recent');
      state.steamWallpaper = (data && data.steam) || null;
    } catch (err) {
      if (!err.unauthorized) state.steamWallpaper = { enabled: true, available: false, wallpaper: null, games: [], note: 'Не удалось прочитать локальные файлы Steam.' };
    }
    state._steamBusy = false;
    applySteamWallpaperDom();
  }
  function updateSteamWallpaperNote() {
    const enabled = !!(state.config && state.config.app && state.config.app.ui_steam_wallpaper);
    const sw = state.steamWallpaper;
    let text = enabled ? 'Ищем обложку…' : 'Выключено.';
    let simpleText = text;
    if (enabled && sw) {
      if (sw.wallpaper) {
        text = 'Фон: ' + sw.wallpaper.name + (sw.note ? '. ' + sw.note : '');
        simpleText = 'Фон: ' + sw.wallpaper.name;
      } else if (sw.note) {
        text = sw.note;
        simpleText = 'Ищем обложку в локальных файлах Steam…';
      }
    }
    setText($('#simple-steam-wallpaper-note'), simpleText);
    setText($('#sys-steam-wallpaper-note'), text);
  }
  function syncWallpaperVisualSettings() {
    const app = (state.config && state.config.app) || {};
    const blur = clampInt(app.ui_wallpaper_blur == null ? 8 : app.ui_wallpaper_blur, 0, 30);
    const bright = clampInt(app.ui_wallpaper_brightness == null ? 65 : app.ui_wallpaper_brightness, 15, 100);
    const full = app.ui_wallpaper_fullscreen !== false;
    const root = document.documentElement;
    root.style.setProperty('--wp-blur', blur + 'px');
    root.style.setProperty('--wp-bright', (bright / 100).toFixed(2));
    if (root.dataset.wpScope !== (full ? 'full' : 'content')) root.dataset.wpScope = full ? 'full' : 'content';
    $$('[data-wp-range]').forEach(function (el) {
      const k = el.dataset.wpRange;
      const v = k === 'ui_wallpaper_blur' ? blur : bright;
      if (document.activeElement !== el && el.value !== String(v)) el.value = String(v);
      const min = num(el.min, 0), max = num(el.max, 100);
      el.style.setProperty('--fill', (max > min ? ((v - min) / (max - min)) * 100 : 0).toFixed(1) + '%');
      const out = $('[data-wp-out="' + k + '"]');
      if (out) setIfDiff(out, v + (k === 'ui_wallpaper_blur' ? ' px' : ' %'));
    });
    const ft = $('[data-wp-toggle="ui_wallpaper_fullscreen"]');
    if (ft && ft.checked !== full) ft.checked = full;
  }

  function applySteamWallpaperDom() {
    syncWallpaperVisualSettings();
    const app = (state.config && state.config.app) || {};
    const enabled = !!app.ui_steam_wallpaper;
    const under = $('#fx-under');
    const sw = state.steamWallpaper;
    const steamWp = enabled && sw && sw.wallpaper && sw.wallpaper.data_url ? sw.wallpaper : null;
    // Custom picture has priority when it is switched on and unlocked.
    const cwp = wallpaperState();
    const custom = cwp.custom || {};
    const cwpEnabled = !!app.ui_custom_wallpaper && !!cwp.unlocked && !!custom.available;
    const customUrl = cwpEnabled && state._cwpBlobUrl ? state._cwpBlobUrl : '';
    const activeUrl = customUrl || (steamWp ? steamWp.data_url : '');
    const activeKind = customUrl ? 'custom' : (steamWp ? 'steam' : '');
    const activeKey = customUrl ? ('custom|' + (state._cwpUrlSig || '')) : (steamWp ? ('steam|' + steamWp.appid) : '');
    if (under && activeUrl) {
      let el = $('#fx-wallpaper');
      if (!el) {
        el = document.createElement('div');
        el.id = 'fx-wallpaper';
        el.className = 'fx-wallpaper';
        el.setAttribute('aria-hidden', 'true');
        under.insertBefore(el, under.firstChild);
      }
      if (el.dataset.wpKey !== activeKey) {
        el.dataset.wpKey = activeKey;
        el.dataset.appid = activeKind === 'steam' ? String(steamWp.appid) : 'custom';
        el.style.backgroundImage = 'url("' + activeUrl + '")';
      }
    }
    const el = $('#fx-wallpaper');
    if (el) {
      el.classList.toggle('is-on', !!activeUrl);
      el.dataset.wpKind = activeKind;
    }
    $$('.steam-preview:not(.cwp-preview)').forEach(function (pv) {
      const wp = steamWp;
      if (wp) {
        pv.hidden = false;
        if (pv.dataset.appid !== String(wp.appid)) {
          pv.dataset.appid = String(wp.appid);
          pv.style.backgroundImage = 'url("' + wp.data_url + '")';
        }
        setText(pv.querySelector('.steam-preview-name'), wp.name);
      } else {
        pv.hidden = true;
        pv.dataset.appid = '';
        pv.style.backgroundImage = '';
        setText(pv.querySelector('.steam-preview-name'), '');
      }
    });
    document.documentElement.dataset.steamWallpaper = enabled ? (steamWp ? 'on' : 'empty') : 'off';
    if (steamWp) document.documentElement.dataset.steamAppid = String(steamWp.appid);
    else delete document.documentElement.dataset.steamAppid;
    document.documentElement.dataset.customWallpaper = cwpEnabled ? (customUrl ? 'on' : 'empty') : 'off';
    updateSteamWallpaperNote();
    updateCustomWallpaperDom();
  }

  // ---- 0.2.11: custom wallpaper (GIF / SVG / JPEG / PNG), locked for 10 h ----
  function wallpaperState() {
    const w = state.wallpaper;
    return (w && typeof w === 'object') ? w : {
      unlocked: false, used_seconds: 0, threshold_seconds: 36000, remaining_seconds: 36000,
      secret_unlocked: false, custom: { available: false },
    };
  }
  function wallpaperUnlocked() { return !!wallpaperState().unlocked; }
  function formatWallpaperRemaining(seconds) {
    const totalMin = Math.max(0, Math.ceil((Number(seconds) || 0) / 60));
    const h = Math.floor(totalMin / 60), m = totalMin % 60;
    return pmL(h + ' ч ' + m + ' мин', h + ' h ' + m + ' min');
  }
  function customWallpaperFieldsHtml(scope) {
    const p = 'cwp-' + scope;
    return '<div class="cwp-block" data-cwp-scope="' + scope + '">' +
      '<div class="cwp-head"><b class="cwp-title">Своя картинка</b><span class="cwp-state" data-cwp-state>Заблокировано</span></div>' +
      '<p class="hint cwp-note" data-cwp-note></p>' +
      '<div class="cwp-lock" data-cwp-lock>' +
        '<div class="cwp-progress" data-cwp-progress role="progressbar" aria-label="Прогресс разблокировки своей картинки" aria-valuemin="0" aria-valuemax="100" aria-valuenow="0"><span data-cwp-bar></span></div>' +
        '<span class="cwp-progress-label" data-cwp-progress-label></span>' +
      '</div>' +
      '<div class="cwp-controls" data-cwp-controls hidden>' +
        '<input type="file" id="' + p + '-file" data-cwp-file accept=".gif,.svg,.jpeg,.jpg,.png,image/gif,image/svg+xml,image/jpeg,image/png" hidden>' +
        '<div class="cwp-row">' +
          '<button type="button" class="btn btn-soft btn-sm" data-cwp-pick>Выбрать картинку</button>' +
          '<label class="switch-row cwp-toggle-row"><span class="switch"><input type="checkbox" data-cwp-toggle><span class="switch-track"></span></span><span class="switch-copy"><b>Показывать фоном</b></span></label>' +
          '<button type="button" class="btn btn-ghost btn-sm" data-cwp-remove>Убрать</button>' +
        '</div>' +
        '<span class="hint cwp-format">GIF, SVG, JPEG, PNG или JPG · до 24 МиБ. Картинка затемняется и размывается, как обои Steam.</span>' +
        '<div class="steam-preview cwp-preview" data-cwp-preview hidden><span class="steam-preview-name" data-cwp-preview-name></span></div>' +
      '</div>' +
      '<p class="hint cwp-msg" data-cwp-msg role="status"></p>' +
    '</div>';
  }
  function updateCustomWallpaperDom() {
    const w = wallpaperState();
    const unlocked = !!w.unlocked;
    const custom = w.custom || {};
    const hasCustom = !!custom.available;
    const app = (state.config && state.config.app) || {};
    const enabled = !!app.ui_custom_wallpaper && hasCustom && unlocked;
    const used = Math.max(0, Number(w.used_seconds) || 0);
    const threshold = Math.max(1, Number(w.threshold_seconds) || 36000);
    const pct = Math.max(0, Math.min(100, Math.round(used / threshold * 100)));
    const remaining = formatWallpaperRemaining(w.remaining_seconds != null ? w.remaining_seconds : Math.max(0, threshold - used));
    const msg = state._cwpMessage || '';
    $$('[data-cwp-scope]').forEach(function (block) {
      block.dataset.unlocked = unlocked ? '1' : '0';
      block.dataset.hasCustom = hasCustom ? '1' : '0';
      const set = function (sel, text) { const el = block.querySelector(sel); if (el && el.textContent !== text) el.textContent = text; };
      set('[data-cwp-state]', unlocked ? pmL('Разблокировано', 'Unlocked') : pmL('Заблокировано', 'Locked'));
      set('[data-cwp-note]', unlocked
        ? (hasCustom ? pmL('Текущая картинка: ' + (custom.name || 'wallpaper'), 'Current picture: ' + (custom.name || 'wallpaper')) : pmL('GIF, SVG, JPEG, PNG или JPG — до 24 МиБ.', 'GIF, SVG, JPEG, PNG or JPG — up to 24 MiB.'))
        : pmL('Откроется через ' + remaining + ' работы программы или секретным кодом в разделе «О программе».', 'Unlocks after ' + remaining + ' of running the program, or with the secret code on the About screen.'));
      const lock = block.querySelector('[data-cwp-lock]');
      if (lock) lock.hidden = unlocked;
      const controls = block.querySelector('[data-cwp-controls]');
      if (controls) controls.hidden = !unlocked;
      const prog = block.querySelector('[data-cwp-progress]');
      if (prog) prog.setAttribute('aria-valuenow', String(pct));
      const bar = block.querySelector('[data-cwp-bar]');
      if (bar) bar.style.width = pct + '%';
      set('[data-cwp-progress-label]', pmL('Наработано ' + Math.floor(used / 3600) + ' ч ' + Math.floor((used % 3600) / 60) + ' мин из 10 ч', 'Elapsed ' + Math.floor(used / 3600) + ' h ' + Math.floor((used % 3600) / 60) + ' min of 10 h'));
      const pick = block.querySelector('[data-cwp-pick]');
      if (pick) pick.disabled = !!state.cwpBusy;
      const remove = block.querySelector('[data-cwp-remove]');
      if (remove) remove.disabled = !!state.cwpBusy || !hasCustom;
      const toggle = block.querySelector('[data-cwp-toggle]');
      if (toggle) { toggle.checked = enabled; toggle.disabled = !!state.cwpBusy || !hasCustom; }
      const preview = block.querySelector('[data-cwp-preview]');
      if (preview) {
        const show = hasCustom && !!state._cwpBlobUrl;
        preview.hidden = !show;
        if (show) {
          if (preview.dataset.cwpSig !== state._cwpUrlSig) {
            preview.dataset.cwpSig = state._cwpUrlSig;
            preview.style.backgroundImage = 'url("' + state._cwpBlobUrl + '")';
          }
          set('[data-cwp-preview-name]', custom.name || 'wallpaper');
        } else {
          preview.dataset.cwpSig = '';
          preview.style.backgroundImage = '';
          set('[data-cwp-preview-name]', '');
        }
      }
      set('[data-cwp-msg]', msg);
    });
  }
  function setCwpMessage(text) {
    state._cwpMessage = text || '';
    state._cwpMessageAt = Date.now();
    updateCustomWallpaperDom();
  }
  async function ensureCustomWallpaperUrl(force) {
    const w = wallpaperState();
    const custom = w.custom || {};
    if (!custom.available) {
      if (state._cwpBlobUrl) { try { URL.revokeObjectURL(state._cwpBlobUrl); } catch (_) {} }
      state._cwpBlobUrl = '';
      state._cwpUrlSig = '';
      return '';
    }
    const sig = [custom.name || '', custom.bytes || 0, custom.uploaded_at || 0].join('|');
    if (!force && state._cwpBlobUrl && state._cwpUrlSig === sig) return state._cwpBlobUrl;
    try {
      const res = await fetch('/api/wallpaper/custom', {
        headers: { 'X-DSM-Token': state.token || '' }, cache: 'no-store', credentials: 'omit',
      });
      if (res.status === 401) { sessionExpired(); return ''; }
      if (!res.ok) return '';
      const blob = await res.blob();
      if (state._cwpBlobUrl) { try { URL.revokeObjectURL(state._cwpBlobUrl); } catch (_) {} }
      state._cwpBlobUrl = URL.createObjectURL(blob);
      state._cwpUrlSig = sig;
      return state._cwpBlobUrl;
    } catch (_) {
      return '';
    }
  }
  async function refreshCustomWallpaper(force) {
    if (force || !state.wallpaper) {
      try {
        const data = await api('/api/wallpaper/status');
        if (data && data.wallpaper) state.wallpaper = data.wallpaper;
      } catch (err) {
        if (err && err.unauthorized) return;
      }
    }
    await ensureCustomWallpaperUrl(force);
    applySteamWallpaperDom();
  }
  function startWallpaperPoll() {
    if (state._cwpTimer) return;
    state._cwpTimer = setInterval(function () {
      if (!state.booted || state.sessionExpired) return;
      if (!wallpaperUnlocked()) refreshCustomWallpaper(false);
    }, 60000);
  }
  function setCustomWallpaperEnabled(on) {
    if (!state.config) return;
    const w = wallpaperState();
    if (on && (!w.unlocked || !(w.custom && w.custom.available))) return;
    const a = appCfgMut();
    a.ui_custom_wallpaper = !!on;
    if (on) a.ui_steam_wallpaper = false;
    applySteamWallpaperDom();
    scheduleSave();
    if (on) ensureCustomWallpaperUrl(false).then(function () { applySteamWallpaperDom(); });
  }
  async function uploadCustomWallpaper(file) {
    if (!file || state.cwpBusy) return;
    if (!wallpaperUnlocked()) { setCwpMessage(pmL('Своя картинка ещё заблокирована.', 'Custom wallpaper is still locked.')); return; }
    state.cwpBusy = true;
    setCwpMessage(pmL('Загружаем…', 'Uploading…'));
    try {
      const res = await fetch('/api/wallpaper/custom', {
        method: 'POST',
        headers: { 'X-DSM-Token': state.token || '', 'X-DSM-Wallpaper-Name': encodeURIComponent(file.name || 'wallpaper') },
        body: file, cache: 'no-store', credentials: 'omit',
      });
      if (res.status === 401) { sessionExpired(); return; }
      let data = null;
      try { data = await res.json(); } catch (_) { data = null; }
      if (!res.ok || !data || data.ok === false) {
        throw new Error((data && data.error) || (pmL('Не удалось загрузить картинку (HTTP ', 'Could not upload the picture (HTTP ') + res.status + ')'));
      }
      state.wallpaper = data.wallpaper || state.wallpaper;
      const a = appCfgMut();
      a.ui_custom_wallpaper = true;
      a.ui_steam_wallpaper = false;
      state._cwpMessage = '';
      await ensureCustomWallpaperUrl(true);
      scheduleSave();
      state._cwpMessage = pmL('Картинка установлена: ' + (file.name || 'wallpaper'), 'Picture set: ' + (file.name || 'wallpaper'));
    } catch (err) {
      state._cwpMessage = err.message || pmL('Не удалось загрузить картинку', 'Failed to load the picture');
    } finally {
      state.cwpBusy = false;
      applySteamWallpaperDom();
    }
  }
  async function removeCustomWallpaper() {
    if (state.cwpBusy) return;
    state.cwpBusy = true;
    updateCustomWallpaperDom();
    try {
      const data = await api('/api/wallpaper/custom', { method: 'DELETE' });
      if (data && data.wallpaper) state.wallpaper = data.wallpaper;
      if (state._cwpBlobUrl) { try { URL.revokeObjectURL(state._cwpBlobUrl); } catch (_) {} }
      state._cwpBlobUrl = '';
      state._cwpUrlSig = '';
      const a = appCfgMut();
      a.ui_custom_wallpaper = false;
      scheduleSave();
      state._cwpMessage = pmL('Картинка удалена.', 'Picture removed.');
    } catch (err) {
      state._cwpMessage = err.message || pmL('Не удалось удалить картинку', 'Could not remove the picture');
    } finally {
      state.cwpBusy = false;
      applySteamWallpaperDom();
    }
  }
  async function unlockWallpaperBySecret() {
    try {
      const data = await api('/api/wallpaper/unlock', { method: 'POST', body: { code: 'secret' } });
      if (data && data.wallpaper) state.wallpaper = data.wallpaper;
      applySteamWallpaperDom();
      if (state.screen === 'about') showAboutUnlockNotice();
      makeToast(pmL('Своя картинка фона разблокирована — откройте «Настройки → Оформление».', 'Custom background picture unlocked — open “Settings → Appearance”.'), 'success', 5200);
    } catch (err) {
      if (!err.unauthorized) makeToast(err.message || pmL('Не удалось разблокировать', 'Unlock failed'), 'error', 4200);
    }
  }
  function showAboutUnlockNotice() {
    const note = $('#about-unlock-note');
    if (!note) return;
    note.hidden = false;
    note.textContent = pmL('Своя картинка фона разблокирована. Откройте «Настройки → Оформление».', 'Custom background picture unlocked. Open “Settings → Appearance”.');
  }
  // Secret code on the About screen: ↑ ↑ ↓ ↓ ← → ← → Triangle.
  const WALLPAPER_SECRET_SEQ = ['dpad_up', 'dpad_up', 'dpad_down', 'dpad_down', 'dpad_left', 'dpad_right', 'dpad_left', 'dpad_right', 'triangle'];
  function trackWallpaperSecret() {
    const l = state.live || {};
    const pressed = Array.isArray(l.pressed) ? l.pressed : [];
    const nowSet = new Set(pressed);
    const prev = state._wpPrevPressed || new Set();
    state._wpPrevPressed = nowSet;
    if (state.screen !== 'about' || wallpaperUnlocked() || document.visibilityState !== 'visible') {
      state._wpSeq = null;
      return;
    }
    let seq = state._wpSeq || { progress: 0, last: 0, start: 0, cooldown: 0 };
    const now = Date.now();
    const edges = [];
    pressed.forEach(function (id) { if (!prev.has(id)) edges.push(id); });
    if (!edges.length) { state._wpSeq = seq; return; }
    if (seq.cooldown && now < seq.cooldown) { state._wpSeq = seq; return; }
    edges.forEach(function (id) {
      const timedOut = (seq.last && now - seq.last > 1500) || (seq.start && now - seq.start > 8000);
      if (timedOut) { seq.progress = 0; seq.start = 0; }
      const expected = WALLPAPER_SECRET_SEQ[Math.min(seq.progress, WALLPAPER_SECRET_SEQ.length - 1)];
      if (id === expected) {
        if (seq.progress === 0) seq.start = now;
        seq.last = now;
        seq.progress += 1;
        if (seq.progress >= WALLPAPER_SECRET_SEQ.length) {
          seq.progress = 0; seq.start = 0; seq.last = 0; seq.cooldown = now + 3000;
          unlockWallpaperBySecret();
        }
      } else if (id === 'dpad_up') {
        seq.progress = 1; seq.start = now; seq.last = now;
      } else {
        seq.progress = 0; seq.start = 0; seq.last = 0;
      }
    });
    state._wpSeq = seq;
  }
  function onCwpClick(e) {
    const el = e.target && e.target.closest ? e.target.closest('[data-cwp-pick],[data-cwp-remove]') : null;
    if (!el) return;
    const block = el.closest('[data-cwp-scope]');
    if (!block) return;
    if (el.hasAttribute('data-cwp-pick')) {
      if (!wallpaperUnlocked() || state.cwpBusy) return;
      const input = block.querySelector('[data-cwp-file]');
      if (input) input.click();
      return;
    }
    if (el.hasAttribute('data-cwp-remove')) removeCustomWallpaper();
  }
  function onCwpChange(e) {
    const el = e.target;
    if (!el || !el.matches) return;
    if (el.matches('[data-cwp-file]')) {
      const file = el.files && el.files[0];
      if (file) uploadCustomWallpaper(file);
      el.value = '';
      return;
    }
    if (el.matches('[data-cwp-toggle]')) setCustomWallpaperEnabled(!!el.checked);
  }

  // ---- 0.2.10-rc3: SOS "Find gamepad" ----
  function refreshLocatorDom() {
    const loc = state.locator || {};
    const active = !!loc.active;
    const secs = Math.max(0, Math.ceil((Number(loc.remaining_ms) || 0) / 1000));
    $$('[data-find-gamepad]').forEach(function (b) {
      b.textContent = active ? ('Остановить поиск (' + secs + ' с)') : 'Найти геймпад';
      b.classList.toggle('is-active', active);
      b.setAttribute('aria-pressed', active ? 'true' : 'false');
      b.dataset.locatorActive = active ? '1' : '0';
      b.disabled = !!state.findBusy;
    });
    const note = $('#simple-find-note');
    if (note) note.textContent = active
      ? 'SOS-вибрация идёт (6×5 с). Остановить — кнопка геймпада или эта кнопка.'
      : 'Вибрация-сигнал, чтобы найти геймпад';
  }
  async function toggleFindGamepad() {
    if (state.findBusy || state.sessionExpired) return;
    state.findBusy = true;
    refreshLocatorDom();
    try {
      const loc = state.locator || {};
      const data = loc.active
        ? await api('/api/gamepad/find', { method: 'DELETE' })
        : await api('/api/gamepad/find', { method: 'POST', body: {} });
      if (data && data.locator) state.locator = data.locator;
    } catch (err) {
      if (!err.unauthorized) makeToast(err.message || 'Не удалось запустить поиск геймпада', 'error', 4200);
    }
    state.findBusy = false;
    refreshLocatorDom();
  }
  function handleFindGamepadClick(e) {
    const b = e.target.closest('[data-find-gamepad]');
    if (!b) return false;
    if (!b.disabled) toggleFindGamepad();
    return true;
  }

  // ---- 0.2.11-beta.2: Simple mode uses the same live photo/vector gamepad as Advanced ----
  function mountSimplePad() {
    const scroll = $('#simple-pad-scroll');
    const src = $('#pad-wrap');
    if (!scroll || !src || $('#simple-pad-wrap')) return;
    const clone = src.cloneNode(true);
    // Prefix every id inside the clone (SVG gradients/patterns keep working
    // standalone, no duplicate ids in the document).
    const ids = [];
    clone.querySelectorAll('[id]').forEach(function (el) { ids.push(el.id); });
    clone.querySelectorAll('[id]').forEach(function (el) { el.id = 'sp-' + el.id; });
    if (ids.length) {
      clone.querySelectorAll('*').forEach(function (el) {
        for (let i = 0; i < el.attributes.length; i++) {
          const a = el.attributes[i];
          if (!a.value || a.value.indexOf('#') < 0) continue;
          let v = a.value;
          ids.forEach(function (id) { v = v.split('#' + id).join('#sp-' + id); });
          if (v !== a.value) el.setAttribute(a.name, v);
        }
      });
    }
    clone.id = 'simple-pad-wrap';
    // The Simple screen is read-only: zones highlight live input but do not
    // open the Advanced inspector on click.
    clone.querySelectorAll('.pad-zone').forEach(function (z) {
      z.removeAttribute('tabindex');
      z.removeAttribute('role');
    });
    clone.querySelectorAll('.pad-tags, .pad-aux').forEach(function (el) {
      el.setAttribute('aria-hidden', 'true');
    });
    scroll.appendChild(clone);
    state._padSig = '';
    state._pressedSig = '';
  }
  // The rich pad is updated by updateLiveDom/applyPadShape for both wraps; here
  // we only refresh the human-readable "pressed" hint under the Simple pad.
  function refreshGamepadDiagram() {
    const txt = $('#simple-pad-pressed');
    if (!txt) return;
    const live = state.live || {};
    const pressed = new Set(Array.isArray(live.pressed) ? live.pressed : []);
    const txtNext = pressed.size ? 'Сейчас: ' + Array.from(pressed).join(', ') : 'Нажмите кнопку или сдвиньте стик';
    if (txt.textContent !== txtNext) txt.textContent = txtNext;
  }

  // ---- Simple screen ----
  function simpleScreenHtml() {
    const app = (state.config && state.config.app) || {};
    return '<div class="simple-wrap">' +
      '<div id="ps-home" class="ps-home" hidden></div>' +
      '<div class="simple-col simple-col-main">' +
      '<section class="card simple-hero">' +
        '<div class="simple-hero-top">' +
          '<div class="simple-conn"><span class="status-dot" id="simple-conn-dot" data-state="idle" aria-hidden="true"></span>' +
            '<div><h2 id="simple-conn-title" class="simple-conn-title">Проверка подключения…</h2><small id="simple-conn-sub"></small></div></div>' +
          '<div class="simple-hero-badges"><span class="mode-chip" id="simple-mode-badge" data-mode="normal"></span>' +
            '<span class="simple-profile-name" id="simple-profile-name"></span></div>' +
        '</div>' +
        '<div class="simple-hero-actions">' +
          '<label class="switch-row simple-enabled-row"><span class="switch switch-lg"><input type="checkbox" id="simple-enabled" checked><span class="switch-track"></span></span>' +
            '<span class="switch-copy"><b id="simple-enabled-title">Ввод включён</b><small id="simple-enabled-hint">Кнопки геймпада управляют мышью и клавиатурой в активном профиле.</small></span></label>' +
          '<div class="simple-find"><button type="button" class="btn btn-soft btn-sm" data-find-gamepad="1" aria-pressed="false">Найти геймпад</button><small class="hint" id="simple-find-note" title="SOS-вибрация 6×5 с; остановить — любая кнопка геймпада">Вибрация-сигнал, чтобы найти геймпад</small></div>' +
        '</div>' +
      '</section>' +
      '<section class="card simple-gamepad" id="simple-gamepad-card">' +
        '<div class="card-head"><div><div class="eyebrow">Геймпад</div><h2 class="card-title">Что нажимаете сейчас</h2>' +
          '<p class="card-desc">Живое изображение геймпада, как в продвинутом режиме: подсвечивает нажатые кнопки, стики и триггеры. Режим и схема переключаются здесь же.</p></div></div>' +
        '<div class="simple-pad-tools">' +
          '<div class="seg seg-xs pad-shape-seg" id="simple-pad-shape-seg" role="group" aria-label="Режим геймпада: авто по HID или семейство эмуляции">' +
            '<button type="button" class="seg-btn is-active" data-pad-shape="auto" aria-pressed="true" title="Авто — режим по HID-идентификатору и INF подключённого устройства">Авто</button>' +
            '<button type="button" class="seg-btn" data-pad-shape="neutral" aria-pressed="false" title="Нейтральная — универсальный HID-режим (Generic HID Game Pad)">Нейтральная</button>' +
            '<button type="button" class="seg-btn" data-pad-shape="dualsense" aria-pressed="false" title="DualSense — логика DualSense с тачпадом и схемой">DualSense</button>' +
            '<button type="button" class="seg-btn" data-pad-shape="xbox" aria-pressed="false" title="Xbox — логика Xbox Wireless и схема A/B/X/Y">Xbox</button>' +
          '</div>' +
        '</div>' +
        '<div class="gamepad-stage simple-gamepad-stage" id="simple-gamepad-body"><div class="pad-scroll" id="simple-pad-scroll"></div></div>' +
        '<p class="hint" id="simple-pad-pressed">Нажмите кнопку или сдвиньте стик</p>' +
        '<div class="pad-mode-panel simple-pad-mode-panel" id="simple-pad-mode-panel">' +
          '<p class="pad-mode-line" id="simple-pad-mode-status">Режим: …</p>' +
          '<p class="pad-mode-line" id="simple-pad-mode-hid"></p>' +
          '<p class="pad-mode-line" id="simple-pad-mode-bridge"></p>' +
          '<p class="pad-mode-line" id="simple-pad-mode-touch"></p>' +
          '<label class="switch-row pad-remember-row"><span class="switch"><input type="checkbox" id="simple-pad-remember" checked><span class="switch-track"></span></span>' +
            '<span class="switch-copy"><b>Сохранять выбор после перезагрузки</b><small>Если выключено, выбор действует только до перезапуска программы и не перезаписывает сохранённую настройку.</small></span></label>' +
        '</div>' +
      '</section>' +
      '<section class="card simple-scenarios">' +
        '<div class="card-head"><div><div class="eyebrow">Сценарии</div><h2 class="card-title">Что настроить</h2>' +
          '<p class="card-desc">Выберите готовый профиль — он станет активным. Ваши привязки кнопок при этом не меняются.</p></div></div>' +
        '<div class="simple-scenario-grid" id="simple-scenarios"></div>' +
        '<div class="simple-browser-picker" id="simple-browser-picker" hidden></div>' +
        '<div class="simple-rec" id="simple-rec" hidden></div>' +
      '</section>' +
      '<section class="card simple-gyro" id="simple-gyro-card">' +
        '<div class="card-head"><div><div class="eyebrow">Гироскоп</div><h2 class="card-title">Прицеливание движением</h2>' +
          '<p class="card-desc">Наклоняйте DualSense, чтобы двигать курсор. Включите прицеливание и проверьте направление по стрелке.</p></div></div>' +
        '<div id="simple-gyro-body">' + gyroSimpleBodyHtml() + '</div>' +
      '</section>' +
      '<section class="card simple-clock" id="simple-clock-card">' +
        '<div class="card-head"><div><div class="eyebrow">Часы</div><h2 class="card-title">Ретро-часы</h2>' +
          '<p class="card-desc">Цвет и наклон цифр в шапке. Большое окно часов и тонкая настройка — в разделе «Настройки → Оформление».</p></div></div>' +
        '<div class="simple-clock-palette">' + clockControlsHtml('simple', app) + '</div>' +
      '</section>' +
      '<section class="card simple-driver-card" id="simple-driver-card" data-state="neutral">' +
        '<span class="simple-driver-icon" aria-hidden="true">' + ICON.info + '</span>' +
        '<div class="simple-driver-copy"><b id="simple-driver-title">Проверка драйвера мыши…</b><p id="simple-driver-text"></p>' +
          '<details class="driver-explain"><summary>Что это и зачем</summary><div class="driver-explain-grid">' +
            '<div><b>Что это</b><span>Необязательный виртуальный HID-драйвер мыши (UMDF 2 + VHF, пользовательский режим). Он создаёт для Windows отдельное виртуальное устройство ввода.</span></div>' +
            '<div><b>Зачем</b><span>Чтобы курсор, кнопки и колесо приходили в игры и приложения с Raw Input как от настоящей мыши. Без драйвера всё работает через стандартный SendInput.</span></div>' +
            '<div><b>Безопасность</b><span>Драйвер не обходит античиты и не используется, когда античит обнаружен. При сбое или удалении драйвера программа сама переключается на SendInput и продолжает работать.</span></div>' +
          '</div></details>' +
        '</div>' +
        '<button type="button" class="btn btn-ghost btn-sm" data-simple-action="driver-details">Открыть в системе</button>' +
      '</section>' +
      '</div>' +
      '<div class="simple-col simple-col-side">' +
      '<section class="card simple-updates" id="simple-updates-card">' +
        '<div class="card-head"><div><div class="eyebrow">Обновления</div><h2 class="card-title">Программа, модули и драйвер</h2>' +
          '<p class="card-desc">Проверка новых версий на GitHub Releases. Расширения (Swipe-KeyPad, голосовой ввод) и драйвер мыши необязательны — обновляйте только то, что используете.</p></div></div>' +
        '<div id="simple-updates-body"></div>' +
      '</section>' +
      '<section class="card simple-updates simple-battery" id="simple-battery-card">' + batteryCardHtml() + '</section>' +
      '<section class="card simple-extra">' +
        '<div class="card-head"><div><div class="eyebrow">Оформление</div><h2 class="card-title">Эффекты, обои и оверлей</h2>' +
          '<p class="card-desc">Тема переключается в шапке (Авто / Солнце / Луна). Здесь — эффекты, обои Steam и оверлей заряда.</p></div></div>' +
        '<div class="simple-theme simple-variant-field"><label class="simple-label" for="simple-ui-variant">Оболочка интерфейса</label>' +
          '<select class="select simple-effects-select" id="simple-ui-variant" data-simple-ui-variant="1" aria-label="Оболочка интерфейса">' +
            '<option value="classic">Classic — лёгкая</option>' +
            '<option value="playstation">PlayStation — плитки и заставка</option>' +
          '</select>' +
          '<small class="hint simple-effects-note">Classic остаётся по умолчанию; PlayStation добавляет домашние плитки, виджеты, визуализатор и заставку запуска. Настройки, профили и шкурки общие.</small></div>' +
        '<div class="simple-theme simple-theme-effects"><span class="simple-label">Эффекты</span><div class="simple-effects-row"><div class="seg" id="simple-effects-seg" role="group" aria-label="Эффекты оформления">' + simpleEffectsSegHtml(app.ui_effects || 'auto') + '</div>' +
          '<select class="select simple-effects-select" id="simple-effect-theme" data-simple-effect-theme="1" aria-label="Набор эффектов">' + effectThemeOptionsHtml(normalizeEffectTheme(app.ui_effect_theme)) + '</select></div>' +
          '<small class="hint simple-effects-note" id="simple-effects-note"></small></div>' +
        '<label class="switch-row"><span class="switch"><input type="checkbox" data-simple-ov="visible"><span class="switch-track"></span></span>' +
          '<span class="switch-copy"><b>Оверлей заряда</b><small>Вертикальный столб заряда DualSense у края экрана.</small></span></label>' +
        '<label class="switch-row"><span class="switch"><input type="checkbox" data-simple-ov="hide_in_games"><span class="switch-track"></span></span>' +
          '<span class="switch-copy"><b>Скрывать оверлей в играх</b><small>В полноэкранных играх столб заряда не показывается.</small></span></label>' +
        '<label class="switch-row"><span class="switch"><input type="checkbox" data-simple-steam-wallpaper="1"><span class="switch-track"></span></span>' +
          '<span class="switch-copy"><b>Обои Steam (локально)</b><small>Фон из обложки игры за последние 2 недели; локальные файлы Steam, без сети.</small></span></label>' +
        '<p class="hint" id="simple-steam-wallpaper-note"></p>' +
        '<div class="steam-preview" id="simple-steam-preview" hidden><span class="steam-preview-name"></span></div>' +
        '<div class="cwp-slot">' + customWallpaperFieldsHtml('simple') + '</div>' +
        '<details class="simple-help"><summary>Что умеют кнопки</summary><ul>' +
          '<li><b>×</b> — левая кнопка мыши, <b>○</b> — правая (в профиле «Рабочий стол»), <b>△</b> — Esc.</li>' +
          '<li><b>Левая ручка</b> двигает курсор, вторая ручка — прокрутка.</li>' +
          '<li><b>D-pad</b> — стрелки и навигация, <b>L3 + R3</b> — Alt+Tab.</li>' +
          '<li>Готовые сочетания для браузера, Telegram и других программ включаются кнопкой «Применить» выше.</li>' +
        '</ul></details>' +
        '<details class="simple-about"><summary>О программе и лицензия</summary><p class="hint" id="simple-license-line" data-license-source="none" data-license-gating="off"></p>' +
          '<button type="button" class="btn btn-soft btn-sm simple-about-open" data-open-about="1">Открыть Credit: документы и благодарности</button></details>' +
      '</section>' +
      '</div>' +
      '<p class="simple-foot">Нужны макросы, слой □, тестер ввода и тонкие настройки? Переключитесь в <b>Продвинутый режим</b> в шапке — все данные сохранятся.</p>' +
    '</div>';
  }
  function simpleScenarioKind(p) {
    if (!p) return '';
    if (p.kind === 'game') return 'игра · handoff';
    if (p.kind === 'browser') return 'браузер';
    return 'обычный';
  }
  function updateSimpleScenarios() {
    const host = $('#simple-scenarios'); if (!host) return;
    const all = profiles().filter(function (p) { return p && p.enabled !== false && p.kind !== 'game'; });
    const d = state.display || {};
    const activeProf = profileById(d.active_profile || '');
    const browserProfiles = all.filter(function (p) { return p.kind === 'browser'; });
    const genericBrowsers = browserProfiles.filter(function (p) { return p.id === 'browser'; });
    const browserTarget = genericBrowsers.length ? genericBrowsers[0] : browserProfiles[0];
    // Casual-friendly order: one "Браузер" group card (with a browser picker
    // below when a browser profile is active) instead of a wall of browsers.
    const priority = ['desktop', 'telegram', 'discord', 'explorer', 'word', 'excel', 'vscode', 'media', 'steam'];
    const ordered = [];
    priority.forEach(function (id) {
      const p = all.find(function (x) { return x.id === id; });
      if (p && ordered.indexOf(p) < 0) ordered.push(p);
    });
    all.forEach(function (p) {
      if (p.kind === 'browser') return;
      if (ordered.length < 9 && ordered.indexOf(p) < 0) ordered.push(p);
    });
    const list = ordered.slice(0, 10);
    const sig = JSON.stringify([
      list.map(function (p) { return [p.id, p.name || p.id, p.kind || 'normal']; }),
      browserProfiles.map(function (p) { return [p.id, p.name || p.id]; }),
      browserTarget ? browserTarget.id : '',
    ]);
    if (host.dataset.sig !== sig) {
      host.dataset.sig = sig;
      const html = ['<button type="button" class="simple-scenario" data-simple-scenario="__auto__"><b>Авто</b><small>по окну под курсором</small></button>'];
      let browserInserted = false;
      const pushBrowser = function () {
        if (browserInserted || !browserTarget) return;
        browserInserted = true;
        html.push('<button type="button" class="simple-scenario simple-scenario-group" data-simple-scenario="__browser_group__"><b>Браузер</b><small>выбор браузера ниже</small></button>');
      };
      list.forEach(function (p) {
        if (!browserInserted && p.id !== 'desktop') pushBrowser();
        html.push('<button type="button" class="simple-scenario" data-simple-scenario="' + escAttr(p.id) + '"><b>' + esc(p.name || p.id) + '</b><small>' + esc(simpleScenarioKind(p)) + '</small></button>');
      });
      pushBrowser();
      host.innerHTML = html.join('');
    }
    $$('[data-simple-scenario]', host).forEach(function (b) {
      const id = b.dataset.simpleScenario;
      let on;
      if (id === '__auto__') on = d.manual !== true;
      else if (id === '__browser_group__') on = !!(activeProf && activeProf.kind === 'browser');
      else on = d.active_profile === id;
      b.classList.toggle('is-active', on);
      b.setAttribute('aria-pressed', on ? 'true' : 'false');
    });
    // Specific browser picker (shown while a browser profile is active).
    const picker = $('#simple-browser-picker');
    if (picker) {
      const isBrowser = !!(activeProf && activeProf.kind === 'browser');
      picker.hidden = !(isBrowser && browserProfiles.length > 0);
      if (!picker.hidden) {
        const psig = JSON.stringify(browserProfiles.map(function (p) { return [p.id, p.name || p.id]; }));
        if (picker.dataset.sig !== psig) {
          picker.dataset.sig = psig;
          picker.innerHTML = '<span class="simple-label">Какой браузер:</span><div class="simple-browser-chips" role="group" aria-label="Выбор браузера">' +
            browserProfiles.map(function (p) {
              return '<button type="button" class="simple-browser-chip" data-simple-browser="' + escAttr(p.id) + '">' + esc(p.name || p.id) + '</button>';
            }).join('') + '</div>';
        }
        $$('[data-simple-browser]', picker).forEach(function (b) {
          const on = d.active_profile === b.dataset.simpleBrowser;
          b.classList.toggle('is-active', on);
          b.setAttribute('aria-pressed', on ? 'true' : 'false');
        });
      }
    }
  }
  function updateSimpleRec() {
    const host = $('#simple-rec'); if (!host) return;
    const d = state.display || {};
    const activeId = d.active_profile || '';
    const rec = (state.recommendations || []).find(function (r) { return r && r.preset === true && r.profile === activeId; });
    let html = '';
    if (rec && !rec.applied) {
      const n = Array.isArray(rec.changes) ? rec.changes.length : 0;
      html = '<div class="simple-rec-row"><div><b>' + esc(rec.title || 'Рекомендованные настройки') + '</b><small>' + esc(rec.description || '') + '</small></div>' +
        '<button type="button" class="btn btn-primary btn-sm" data-simple-apply-rec="' + escAttr(rec.id) + '"' + (state.recBusyId ? ' disabled' : '') + '>' +
        (state.recBusyId ? 'Применяем…' : 'Применить' + (n ? ' (' + n + ')' : '')) + '</button></div>';
    } else if (state.undoRec && state.undoRec.profile === activeId) {
      html = '<div class="simple-rec-row"><div><b>Настройки применены</b><small>Можно вернуть прежние привязки профиля одним нажатием.</small></div>' +
        '<button type="button" class="btn btn-soft btn-sm" data-simple-undo="1"' + (state.undoBusy ? ' disabled' : '') + '>' + (state.undoBusy ? 'Возвращаем…' : 'Вернуть мои настройки') + '</button></div>';
    } else if (rec && rec.applied) {
      html = '<div class="simple-rec-row is-done"><div><b>' + esc(rec.title || 'Рекомендованные настройки') + '</b><small>Готовая раскладка уже применена к профилю.</small></div>' +
        '<span class="applied-badge">' + ICON.check + 'Применено</span></div>';
    }
    host.innerHTML = html;
    host.hidden = !html;
  }
  function updateSimpleDom() {
    if (!state.config) return;
    const host = $('#screen-simple'); if (!host) return;
    if (!state._simpleBuilt || !$('#simple-enabled', host)) {
      host.innerHTML = simpleScreenHtml();
      state._simpleBuilt = true;
      syncRanges(host);
      applyClockPalette();
      updateClock(true);
    }
    const d = state.display || {};
    const cfg = state.config || {};
    const app = cfg.app || {};
    const ov = cfg.overlay || {};
    const connected = d.connected === true;
    const kind = effectiveSimplePadKind();
    const gcard = $('#simple-gamepad-card');
    if (gcard && gcard.dataset.controllerKind !== kind) gcard.dataset.controllerKind = kind;
    if (!$('#simple-pad-wrap') || !$('#simple-pad-wrap .pad-tags')) {
      mountSimplePad();
      renderPadTags();
      applyPadShape(false);
      if (state.live) updateLiveDom();
    }
    const gyroCard = $('#simple-gyro-card');
    if (gyroCard) gyroCard.hidden = kind === 'xbox_wireless';
    const dot = $('#simple-conn-dot');
    if (dot) dot.dataset.state = connected ? 'on' : (d.dry_run ? 'idle' : 'idle');
    setText($('#simple-conn-title'), connected ? (controllerName() + ' подключён') : 'Геймпад не найден');
    const tr = d.transport === 'bluetooth' ? 'Bluetooth' : (d.transport === 'usb' ? 'USB' : '');
    const batt = d.battery && typeof d.battery.percent === 'number' ? d.battery.percent + '%' : '';
    setText($('#simple-conn-sub'), connected ? [tr, batt, d.full_mode === false ? 'простой режим BT' : ''].filter(Boolean).join(' · ') : 'Подключите геймпад по USB или Bluetooth — настройки уже доступны.');
    const mode = d.mode || 'normal';
    const badge = $('#simple-mode-badge');
    if (badge) { badge.dataset.mode = mode; badge.textContent = modeLabel(mode); badge.title = displayReasonText(d) || modeLabel(mode); }
    setText($('#simple-profile-name'), 'Профиль: ' + (d.active_profile_name || d.active_profile || '—') + (d.manual ? ' · выбран вручную' : ' · авто'));
    const paused = isPaused();
    const en = $('#simple-enabled');
    if (en) { en.checked = !paused; en.disabled = !!state.enabledBusy; }
    setText($('#simple-enabled-title'), paused ? 'Ввод на паузе' : 'Ввод включён');
    setText($('#simple-enabled-hint'), paused ? 'Нажмите, чтобы вернуть управление мышью и клавиатурой.' : 'Кнопки геймпада управляют мышью и клавиатурой в активном профиле.');
    const effCur = app.ui_effects || 'auto';
    $$('#screen-simple [data-simple-effects]').forEach(function (b) {
      const on = b.dataset.simpleEffects === effCur;
      b.classList.toggle('is-active', on);
      b.setAttribute('aria-pressed', on ? 'true' : 'false');
    });
    const themeSel = $('#simple-effect-theme');
    if (themeSel) themeSel.value = normalizeEffectTheme(app.ui_effect_theme);
    const clockSel = $('#simple-clock-palette');
    if (clockSel) clockSel.value = normalizeClockPalette(app.clock_palette);
    applyClockPalette();
    const steamCb = $('#screen-simple [data-simple-steam-wallpaper]');
    if (steamCb) steamCb.checked = !!app.ui_steam_wallpaper;
    updateEffectsNotes();
    updateSteamWallpaperNote();
    $$('#screen-simple [data-simple-ov]').forEach(function (cb) {
      cb.checked = !!ov[cb.dataset.simpleOv];
    });
    updateSimpleScenarios();
    updateSimpleRec();
    syncGyroControls();
    refreshGyroCard();
    const info = driverStatusInfo(d);
    const card = $('#simple-driver-card');
    if (card) {
      card.dataset.state = info.cls;
      setText($('#simple-driver-title'), info.title);
      setText($('#simple-driver-text'), info.text);
    }
    refreshUpdatesDom(false);
    refreshBatteryDom();
    updateLicenseDom();
    refreshLocatorDom();
    syncPadModeUi();
    refreshGamepadDiagram();
    syncVariantControls();
  }
  function renderSimpleScreen() {
    if (!state.config) return;
    const host = $('#screen-simple'); if (!host) return;
    if (!state._simpleBuilt || !$('#simple-enabled', host)) {
      host.innerHTML = simpleScreenHtml();
      state._simpleBuilt = true;
      syncRanges(host);
      applyClockPalette();
      updateClock(true);
    }
    updateSimpleDom();
    updateCustomWallpaperDom();
    if (window.PSShell && typeof window.PSShell.onSimpleRendered === 'function') {
      try { window.PSShell.onSimpleRendered(); } catch (_) { /* ignore */ }
    }
  }
  function onSimpleClick(e) {
    if (!state.config) return;
    if (handleUpdateControlClick(e)) return;
    if (handleBatteryControlClick(e)) return;
    if (handleFindGamepadClick(e)) return;
    const shapeBtn = e.target.closest('#simple-pad-shape-seg [data-pad-shape]');
    if (shapeBtn) {
      if (state._padModeBusy) return;
      const val = shapeBtn.dataset.padShape;
      if (val === 'auto' || PAD_SHAPES.indexOf(val) >= 0) setPadMode(val);
      return;
    }
    const sc = e.target.closest('[data-simple-scenario]');
    if (sc) {
      const id = sc.dataset.simpleScenario;
      if (id === '__auto__') activateProfile(null);
      else if (id === '__browser_group__') {
        const all = profiles().filter(function (p) { return p && p.enabled !== false && p.kind === 'browser'; });
        const target = all.find(function (p) { return p.id === 'browser'; }) || all[0];
        if (target) activateProfile(target.id);
      }
      else activateProfile(id);
      return;
    }
    const br = e.target.closest('[data-simple-browser]');
    if (br) { activateProfile(br.dataset.simpleBrowser); return; }
    const apply = e.target.closest('[data-simple-apply-rec]');
    if (apply) { if (!apply.disabled) applyRecommendation(apply.dataset.simpleApplyRec); return; }
    if (e.target.closest('[data-simple-undo]')) { undoLastRecommendation(); return; }
    const eff = e.target.closest('[data-simple-effects]');
    if (eff) {
      const a = appCfgMut();
      const v = eff.dataset.simpleEffects;
      a.ui_effects = (v === 'on' || v === 'off') ? v : 'auto';
      applyTheme();
      updateSimpleDom();
      scheduleSave();
      return;
    }
    const act = e.target.closest('[data-simple-action]');
    if (act) {
      if (act.dataset.simpleAction === 'driver-details') { state.driverFoldOpen = true; state.sysTab = 'input'; switchUiMode('advanced', { screen: 'system', scrollTo: '#sys-driver-fold' }); }
      else if (act.dataset.simpleAction === 'gyro-details') { state.sysTab = 'gyro'; switchUiMode('advanced', { screen: 'system', scrollTo: '#sys-gyro-card' }); }
      return;
    }
  }
  function onSimpleInput(e) {
    const el = e.target;
    if (!el || !el.matches || !state.config) return;
    if (el.matches('[data-gyro-range]')) { handleGyroInput(el); return; }
  }
  function onSimpleChange(e) {
    const el = e.target;
    if (!el || !el.matches || !state.config) return;
    if (el.matches('[data-simple-ui-variant]')) { setUiVariant(el.value); return; }
    if (el.id === 'simple-enabled') { setEnabled(!!el.checked); return; }
    if (el.id === 'simple-pad-remember') { setPadMode(currentPadModeSelection(), !!el.checked); return; }
    if (el.matches('[data-simple-clock-palette]')) {
      setClockPaletteValue(el.value);
      updateSimpleDom();
      return;
    }
    if (el.matches('[data-simple-effect-theme]')) {
      const a = appCfgMut();
      a.ui_effect_theme = normalizeEffectTheme(el.value);
      applyTheme();
      updateSimpleDom();
      scheduleSave();
      return;
    }
    if (el.matches('[data-simple-steam-wallpaper]')) {
      const a = appCfgMut();
      a.ui_steam_wallpaper = !!el.checked;
      if (el.checked) a.ui_custom_wallpaper = false;
      applySteamWallpaperDom();
      refreshSteamWallpaper(false);
      updateSimpleDom();
      scheduleSave();
      return;
    }
    if (handleGyroChange(el)) return;
    if (el.matches('[data-simple-app-toggle]')) {
      const a = appCfgMut();
      a[el.dataset.simpleAppToggle] = !!el.checked;
      scheduleSave();
      refreshUpdatesDom(true);
      return;
    }
    if (el.matches('[data-simple-ov]')) {
      if (!state.config.overlay || typeof state.config.overlay !== 'object') state.config.overlay = {};
      state.config.overlay[el.dataset.simpleOv] = !!el.checked;
      scheduleSave();
      return;
    }
  }
  async function undoLastRecommendation() {
    const u = state.undoRec;
    if (!u || !u.token || state.undoBusy || state.sessionExpired) return;
    state.undoBusy = true;
    updateSimpleDom();
    try {
      await flushSaveNow();
      const resp = await api('/api/recommendations/undo', { method: 'POST', body: { token: u.token } });
      if (resp && resp.ok && resp.config) {
        clearTimeout(state.saveTimer); state.saveTimer = null;
        state.undoRec = null;
        adoptExternalConfig(resp.config, resp.save || {});
        makeToast('Прежние настройки профиля восстановлены', 'success', 3000);
        try { await loadBootstrap({ refresh: true }); } catch (_) { /* keep local state */ }
      } else {
        state.undoRec = null;
        makeToast((resp && resp.error) || 'Не удалось вернуть настройки', 'error', 5000);
      }
    } catch (err) {
      if (!err.unauthorized) makeToast('Не удалось вернуть настройки: ' + err.message, 'error', 6000);
    }
    state.undoBusy = false;
    refreshUiFromState();
  }

  /* ---------------------------------------------------------------------- *
   *  0.2.11 AUDIO ENGINE SCREEN (lazy dsm-audio service; /api/audio/*)
   * ---------------------------------------------------------------------- */
  function renderAudioScreen() {
    const host = $('#screen-audio');
    if (!host) return;
    if (!host.dataset.ready) {
      host.innerHTML =
        '<div class="card audio-card">' +
          '<div class="card-head">' +
            '<div>' +
              '<div class="eyebrow">Локальный движок</div>' +
              '<h2 class="card-title">Проигрыватель и конвертер</h2>' +
              '<p class="card-desc">Локальный WAV, FLAC, MP3 или MIDI через встроенный dsm-audio. Конвертация в WAV и FLAC — офлайн; поток открывается только по кнопке «Играть».</p>' +
            '</div>' +
            '<button type="button" class="btn btn-soft btn-sm" data-audio-refresh>Обновить статус</button>' +
          '</div>' +
          '<div class="audio-grid">' +
            '<div class="audio-block">' +
              '<span class="audio-label">Источник</span>' +
              '<div class="audio-file">' +
                '<input type="file" id="audio-file" accept=".wav,.flac,.mp3,.mid,.midi,audio/wav,audio/flac,audio/x-flac,audio/mpeg,audio/midi" data-audio-file hidden>' +
                '<button type="button" class="btn btn-soft btn-sm" data-audio-pick>Выбрать WAV, FLAC, MP3 или MIDI</button>' +
                '<span class="audio-source-name" data-audio-out="name">Файл не загружен</span>' +
              '</div>' +
              '<span class="audio-label">Локальные файлы, без сети и внешних утилит.</span>' +
            '</div>' +
            '<dl class="audio-meta">' +
              '<div><dt>Формат</dt><dd data-audio-out="kind">—</dd></div>' +
              '<div><dt>Длительность</dt><dd data-audio-out="duration">—</dd></div>' +
              '<div><dt>Состояние</dt><dd data-audio-out="state">Остановлено</dd></div>' +
              '<div><dt>Частота</dt><dd data-audio-out="rate">—</dd></div>' +
              '<div><dt>Каналы</dt><dd data-audio-out="channels">—</dd></div>' +
              '<div><dt>Голоса (пик / лимит)</dt><dd data-audio-out="voices">— / 24</dd></div>' +
            '</dl>' +
          '</div>' +
          '<div class="audio-transport">' +
            '<div class="audio-btns">' +
              '<button type="button" class="btn btn-primary btn-sm" data-audio-play>Играть</button>' +
              '<button type="button" class="btn btn-soft btn-sm" data-audio-pause>Пауза</button>' +
              '<button type="button" class="btn btn-soft btn-sm" data-audio-resume>Продолжить</button>' +
              '<button type="button" class="btn btn-soft btn-sm" data-audio-stop>Стоп</button>' +
            '</div>' +
            '<label class="audio-seek"><span class="audio-label">Позиция</span>' +
              '<input type="range" min="0" max="1" step="0.05" value="0" data-audio-seek aria-label="Позиция">' +
              '<output data-audio-out="position">0.00</output></label>' +
            '<label class="audio-volume"><span class="audio-label">Громкость</span>' +
              '<input type="range" min="0" max="1.5" step="0.05" value="0.8" data-audio-volume aria-label="Громкость">' +
              '<output data-audio-out="volume">0.80</output></label>' +
          '</div>' +
          '<div class="audio-export">' +
            '<label>Контейнер<select class="select" data-audio-container>' +
              '<option value="wav">WAV</option><option value="flac">FLAC</option>' +
            '</select></label>' +
            '<label data-audio-opt="wav">Формат WAV<select class="select" data-audio-format>' +
              '<option value="i16">16-bit PCM (i16)</option>' +
              '<option value="u8">8-bit PCM (u8)</option>' +
              '<option value="i32">32-bit PCM (i32)</option>' +
              '<option value="f32">32-bit float (f32)</option>' +
            '</select></label>' +
            '<label data-audio-opt="flac" hidden>Разрядность FLAC<select class="select" data-audio-bits>' +
              '<option value="16">16 бит</option><option value="24">24 бит</option><option value="8">8 бит</option>' +
            '</select></label>' +
            '<label>Частота дискретизации<select class="select" data-audio-rate>' +
              '<option value="48000">48000</option><option value="44100">44100</option>' +
            '</select></label>' +
            '<label>Каналы экспорта<select class="select" data-audio-channels>' +
              '<option value="2">Stereo (2)</option><option value="1">Mono (1)</option>' +
            '</select></label>' +
            '<div class="audio-actions">' +
              '<button type="button" class="btn btn-soft btn-sm" data-audio-render>Проверить рендер</button>' +
              '<button type="button" class="btn btn-soft btn-sm" data-audio-export>Скачать WAV</button>' +
              '<button type="button" class="btn btn-soft btn-sm" data-audio-midi>Сохранить MIDI</button>' +
            '</div>' +
          '</div>' +
          '<p class="hint audio-message" data-audio-out="message" role="status"></p>' +
        '</div>' +
        '<div class="card audio-card" id="music-tempo-card">' +
          '<div class="card-head">' +
            '<div>' +
              '<div class="eyebrow">Tempo Reader · Tempo-locked</div>' +
              '<h2 class="card-title">Темп, тональность и слой в темпе</h2>' +
              '<p class="card-desc">Считывает темп (дробный BPM), фазу бита, тональность и грув из загруженного трека и собирает 4-тактовый слой в этом темпе. Анализ и рендер — офлайн, без сети.</p>' +
            '</div>' +
          '</div>' +
          '<div class="audio-tempo-bar">' +
            '<button type="button" class="btn btn-primary btn-sm" data-music-analyze>Определить темп и ключ</button>' +
            '<label>Стиль слоя<select class="select" data-music-style>' +
              '<option value="auto">Авто по звучанию</option>' +
              '<option value="racer">Racer · Synthwave</option>' +
              '<option value="toon">Toon · Polka</option>' +
              '<option value="kitchen">Kitchen · Disco-Funk</option>' +
              '<option value="ocean">Ocean · Cinematic</option>' +
            '</select></label>' +
            '<label>Слои<select class="select" data-music-layers>' +
              '<option value="accompaniment">Аккомпанемент (барабаны, бас, пэд, арп)</option>' +
              '<option value="all">Все слои (+ лид, FX)</option>' +
              '<option value="drums,bass,harmony">Барабаны, бас, пэд</option>' +
              '<option value="drums,bass,harmony,arp,lead">Без FX</option>' +
            '</select></label>' +
            '<button type="button" class="btn btn-soft btn-sm" data-music-prepare>Создать слой в темпе</button>' +
            '<button type="button" class="btn btn-soft btn-sm" data-music-export>Скачать WAV слоя</button>' +
          '</div>' +
          '<dl class="audio-meta audio-tempo-meta">' +
            '<div><dt>Темп</dt><dd data-music-out="bpm">—</dd></div>' +
            '<div><dt>Тональность</dt><dd data-music-out="key">—</dd></div>' +
            '<div><dt>Уверенность</dt><dd data-music-out="conf">—</dd></div>' +
            '<div><dt>Захват</dt><dd data-music-out="lock">—</dd></div>' +
            '<div><dt>До доли / такта</dt><dd data-music-out="phase">—</dd></div>' +
            '<div><dt>Грув</dt><dd data-music-out="groove">—</dd></div>' +
            '<div><dt>Слой</dt><dd data-music-out="layer">—</dd></div>' +
            '<div><dt>Длина лупа</dt><dd data-music-out="loop">—</dd></div>' +
          '</dl>' +
          '<p class="hint audio-message" data-music-out="message" role="status"></p>' +
        '</div>' +
        '<div class="card audio-card" id="music-director-card">' +
          '<div class="card-head"><div>' +
            '<div class="eyebrow">MusicDirector · Adaptive</div>' +
            '<h2 class="card-title">Адаптивная музыка и переходы</h2>' +
            '<p class="card-desc">Приоритеты: Electronika > внешний трек > эмбиент оболочки > тишина. AdaptiveScore (base, percussion, lead, fx) по состояниям menu/game/idle/loading/notification, Follow по TempoReader и beat-synced переходы. WASAPI открывается только по кнопке «Играть музыку».</p>' +
          '</div></div>' +
          '<div class="audio-tempo-bar">' +
            '<label>Цель<select class="select" data-md-target>' +
              '<option value="auto" selected>Авто (по готовности)</option>' +
              '<option value="layer">Слой в темпе</option>' +
              '<option value="adaptive">AdaptiveScore</option>' +
              '<option value="external">Внешний трек</option>' +
            '</select></label>' +
            '<label>Состояние<select class="select" data-md-state>' +
              '<option value="menu">Меню</option>' +
              '<option value="game" selected>Игра</option>' +
              '<option value="idle">Простой</option>' +
              '<option value="loading">Загрузка</option>' +
              '<option value="notification">Уведомление</option>' +
            '</select></label>' +
            '<label>Стиль Adaptive<select class="select" data-md-style>' +
              '<option value="racer" selected>Racer · Synthwave</option>' +
              '<option value="toon">Toon · Polka</option>' +
              '<option value="kitchen">Kitchen · Disco-Funk</option>' +
              '<option value="ocean">Ocean · Cinematic</option>' +
            '</select></label>' +
            '<button type="button" class="btn btn-soft btn-sm" data-md-state-apply>Сменить состояние</button>' +
            '<button type="button" class="btn btn-soft btn-sm" data-md-prepare-adaptive>Подготовить Adaptive</button>' +
            '<button type="button" class="btn btn-primary btn-sm" data-md-play>Играть музыку</button>' +
            '<button type="button" class="btn btn-soft btn-sm" data-md-pause>Пауза</button>' +
            '<button type="button" class="btn btn-soft btn-sm" data-md-resume>Продолжить</button>' +
            '<button type="button" class="btn btn-soft btn-sm" data-md-stop>Стоп</button>' +
          '</div>' +
          '<div class="audio-tempo-bar">' +
            '<label>Синхронизация<select class="select" data-md-lock>' +
              '<option value="follow" selected>Следовать темпу</option>' +
              '<option value="lock-once">Зафиксировать темп</option>' +
              '<option value="no-lock">Без привязки</option>' +
            '</select></label>' +
            '<label>Октава<select class="select" data-md-octave>' +
              '<option value="auto" selected>Авто</option>' +
              '<option value="half">Половина</option>' +
              '<option value="double">Двойной</option>' +
              '<option value="exact">Точно</option>' +
            '</select></label>' +
            '<label>Квантование<select class="select" data-md-quantize>' +
              '<option value="bar" selected>Такт</option>' +
              '<option value="two-bars">2 такта</option>' +
              '<option value="beat">Доля</option>' +
              '<option value="off">Выкл</option>' +
            '</select></label>' +
            '<button type="button" class="btn btn-soft btn-sm" data-md-sync>Применить sync</button>' +
            '<label>Переход<select class="select" data-md-transition>' +
              '<option value="riser" selected>Riser (нарастание)</option>' +
              '<option value="build-up">Build-up (подъём)</option>' +
              '<option value="fill">Fill (дробь)</option>' +
              '<option value="drop">Drop (удар)</option>' +
              '<option value="crossfade">Crossfade (кроссфейд)</option>' +
            '</select></label>' +
            '<button type="button" class="btn btn-soft btn-sm" data-md-transition-go>Переход по доле</button>' +
          '</div>' +
          '<dl class="audio-meta audio-tempo-meta">' +
            '<div><dt>MusicDirector</dt><dd data-md-out="director">—</dd></div>' +
            '<div><dt>Приоритеты</dt><dd data-md-out="claims">—</dd></div>' +
            '<div><dt>Воспроизведение</dt><dd data-md-out="playback">—</dd></div>' +
            '<div><dt>Sync</dt><dd data-md-out="sync">—</dd></div>' +
            '<div><dt>AdaptiveScore</dt><dd data-md-out="adaptive">—</dd></div>' +
            '<div><dt>Переход</dt><dd data-md-out="transition">—</dd></div>' +
          '</dl>' +
          '<p class="hint audio-message" data-md-out="message" role="status"></p>' +
        '</div>' +
        '<div class="card audio-card" id="studio-fx-card">' +
          '<div class="card-head">' +
            '<div>' +
              '<div class="eyebrow">Studio FX · Master</div>' +
              '<h2 class="card-title">Студийные эффекты и мастер</h2>' +
              '<p class="card-desc">Рендерит песню выбранного стиля через студийную FX-цепочку (EQ, компрессор, сатурация, хорус, дилэй, FDN-реверб) и мастер (glue, LUFS, safe-master). Офлайн, 48 кГц.</p>' +
            '</div>' +
          '</div>' +
          '<div class="audio-tempo-bar">' +
            '<label>Стиль песни<select class="select" data-studio-style>' +
              '<option value="racer">Racer · Synthwave</option>' +
              '<option value="toon">Toon · Polka</option>' +
              '<option value="kitchen">Kitchen · Disco-Funk</option>' +
              '<option value="ocean">Ocean · Cinematic</option>' +
            '</select></label>' +
            '<button type="button" class="btn btn-primary btn-sm" data-studio-render>Рендер Studio (FX + мастер)</button>' +
            '<button type="button" class="btn btn-soft btn-sm" data-studio-export>Скачать WAV Studio</button>' +
          '</div>' +
          '<dl class="audio-meta audio-tempo-meta">' +
            '<div><dt>Пресет</dt><dd data-studio-out="preset">—</dd></div>' +
            '<div><dt>LUFS до / после</dt><dd data-studio-out="lufs">—</dd></div>' +
            '<div><dt>Цель LUFS</dt><dd data-studio-out="target">—</dd></div>' +
            '<div><dt>True-peak после</dt><dd data-studio-out="truepeak">—</dd></div>' +
            '<div><dt>Пик сэмпла</dt><dd data-studio-out="peak">—</dd></div>' +
            '<div><dt>Драйв</dt><dd data-studio-out="drive">—</dd></div>' +
            '<div><dt>FX-хвост</dt><dd data-studio-out="tail">—</dd></div>' +
            '<div><dt>Рендер</dt><dd data-studio-out="render">—</dd></div>' +
          '</dl>' +
          '<p class="hint audio-message" data-studio-out="message" role="status"></p>' +
        '</div>' +
        '<div class="card audio-card" id="generative-card">' +
          '<div class="card-head"><div>' +
            '<div class="eyebrow">Generative · Step 3</div>' +
            '<h2 class="card-title">Эмбиент и музыка ожидания</h2>' +
            '<p class="card-desc">Пространственный эмбиент (пэды, колокольчики, шумовые свеллы, саб-дрон) и адаптивная музыка ожидания (Arrival → Pulse → Drift → Patience, энтропия не растёт). Офлайн, 48 кГц, safe-master.</p>' +
          '</div></div>' +
          '<div class="audio-tempo-bar">' +
            '<label>Лад эмбиента<select class="select" data-ambient-mode>' +
              '<option value="lydian">Lydian</option><option value="dorian">Dorian</option>' +
              '<option value="aeolian">Aeolian</option><option value="pentatonic">Pentatonic</option>' +
            '</select></label>' +
            '<label>Длина лупа<select class="select" data-ambient-duration>' +
              '<option value="8">8 с</option><option value="16" selected>16 с</option><option value="30">30 с</option>' +
            '</select></label>' +
            '<button type="button" class="btn btn-primary btn-sm" data-ambient-render>Рендер эмбиента</button>' +
            '<button type="button" class="btn btn-soft btn-sm" data-ambient-export>Скачать WAV эмбиента</button>' +
          '</div>' +
          '<dl class="audio-meta audio-tempo-meta">' +
            '<div><dt>Эмбиент</dt><dd data-gen-out="ambient">—</dd></div>' +
            '<div><dt>LUFS эмбиента</dt><dd data-gen-out="ambient_lufs">—</dd></div>' +
            '<div><dt>True-peak эмбиента</dt><dd data-gen-out="ambient_tp">—</dd></div>' +
          '</dl>' +
          '<div class="audio-tempo-bar">' +
            '<label>Ожидание<select class="select" data-waiting-expected>' +
              '<option value="6">6 с (Arrival → Patience)</option>' +
              '<option value="12" selected>12 с (4 фазы)</option>' +
              '<option value="30">30 с (4 фазы)</option>' +
              '<option value="open">Открытое (30 с луп)</option>' +
            '</select></label>' +
            '<label>Срочность<select class="select" data-waiting-urgency>' +
              '<option value="0.3" selected>0.30</option><option value="0">0.00</option>' +
              '<option value="0.7">0.70</option><option value="1">1.00</option>' +
            '</select></label>' +
            '<button type="button" class="btn btn-primary btn-sm" data-waiting-render>Рендер ожидания</button>' +
            '<button type="button" class="btn btn-soft btn-sm" data-waiting-export>Скачать WAV ожидания</button>' +
          '</div>' +
          '<dl class="audio-meta audio-tempo-meta">' +
            '<div><dt>План ожидания</dt><dd data-gen-out="waiting">—</dd></div>' +
            '<div><dt>LUFS ожидания</dt><dd data-gen-out="waiting_lufs">—</dd></div>' +
            '<div><dt>True-peak ожидания</dt><dd data-gen-out="waiting_tp">—</dd></div>' +
          '</dl>' +
          '<p class="hint audio-message" data-gen-out="message" role="status"></p>' +
        '</div>' +
        '<div class="card audio-card" id="surround-card">' +
          '<div class="card-head"><div>' +
            '<div class="eyebrow">Surround 5.1 · ITU-R BS.775</div>' +
            '<h2 class="card-title">Объёмный звук 5.1</h2>' +
            '<p class="card-desc">Апмикс в 5.1 (FL, FR, FC, LFE, BL, BR): центр по корреляции, декорелированные тылы, LFE 80 Гц и bass management. Экспорт 6-канального WAV и стерео-даунмикса, вывод через WASAPI shared.</p>' +
          '</div></div>' +
          '<div class="audio-tempo-bar">' +
            '<label>Источник 5.1<select class="select" data-surround-source>' +
              '<option value="song">Песня (Song Engine)</option>' +
              '<option value="ambient" selected>Эмбиент</option>' +
              '<option value="waiting">Музыка ожидания</option>' +
            '</select></label>' +
            '<label>Стиль песни<select class="select" data-surround-style>' +
              '<option value="ocean" selected>Ocean · Cinematic</option>' +
              '<option value="racer">Racer · Synthwave</option>' +
              '<option value="toon">Toon · Polka</option>' +
              '<option value="kitchen">Kitchen · Disco-Funk</option>' +
            '</select></label>' +
            '<label>Лад эмбиента<select class="select" data-surround-mode>' +
              '<option value="lydian">Lydian</option><option value="dorian">Dorian</option>' +
              '<option value="aeolian">Aeolian</option><option value="pentatonic">Pentatonic</option>' +
            '</select></label>' +
            '<label>Длина 5.1<select class="select" data-surround-duration>' +
              '<option value="8" selected>8 с</option><option value="16">16 с</option><option value="30">30 с</option>' +
            '</select></label>' +
            '<label>Bass management<select class="select" data-surround-bass>' +
              '<option value="0" selected>Выкл</option><option value="1">Вкл (80 Гц)</option>' +
            '</select></label>' +
            '<button type="button" class="btn btn-primary btn-sm" data-surround-render>Рендер 5.1</button>' +
          '</div>' +
          '<dl class="audio-meta audio-tempo-meta">' +
            '<div><dt>5.1 поток</dt><dd data-surround-out="stream">—</dd></div>' +
            '<div><dt>True-peak 5.1</dt><dd data-surround-out="truepeak">—</dd></div>' +
            '<div><dt>LUFS 5.1</dt><dd data-surround-out="lufs">—</dd></div>' +
            '<div><dt>LFE > 180 Гц</dt><dd data-surround-out="lfe">—</dd></div>' +
            '<div><dt>Даунмикс</dt><dd data-surround-out="downmix">—</dd></div>' +
            '<div><dt>WASAPI 5.1</dt><dd data-surround-out="playback">—</dd></div>' +
          '</dl>' +
          '<div class="audio-tempo-bar">' +
            '<button type="button" class="btn btn-soft btn-sm" data-surround-export>Скачать 5.1 WAV</button>' +
            '<button type="button" class="btn btn-soft btn-sm" data-surround-export24>Скачать 5.1 WAV 24 бит</button>' +
            '<button type="button" class="btn btn-soft btn-sm" data-surround-downmix>Скачать стерео-даунмикс</button>' +
            '<button type="button" class="btn btn-soft btn-sm" data-surround-play>Играть 5.1</button>' +
            '<button type="button" class="btn btn-soft btn-sm" data-surround-pause>Пауза 5.1</button>' +
            '<button type="button" class="btn btn-soft btn-sm" data-surround-stop>Стоп 5.1</button>' +
          '</div>' +
          '<p class="hint audio-message" data-surround-out="message" role="status"></p>' +
        '</div>';
      host.dataset.ready = '1';
    }
    refreshAudioStatus(false);
    refreshMusicStatus(true);
    refreshStudioStatus(true);
    refreshGenerativeStatus(true);
    refreshSurroundStatus(true);
    startAudioPolling();
  }

  function startAudioPolling() {
    if (state.audioPollTimer) return;
    state.audioPollTimer = setInterval(function () {
      if (state.screen === 'audio' && state.booted) refreshAudioStatus(true);
    }, 650);
  }
  function stopAudioPolling() {
    if (state.audioPollTimer) { clearInterval(state.audioPollTimer); state.audioPollTimer = null; }
  }

  async function refreshSurroundStatus(silent) {
    if (state._surroundRefreshing) return;
    state._surroundRefreshing = true;
    try {
      const data = await api('/api/audio/surround/status');
      const prev = JSON.stringify(state.surround);
      if (data && data.surround) state.surround = data.surround;
      if (prev !== JSON.stringify(state.surround) || !silent) updateSurroundDom();
      else updateSurroundControls();
    } catch (err) {
      if (!silent && !err.unauthorized) setSurroundMessage(pmL('Surround-модуль недоступен', 'Surround module is unavailable'));
    } finally {
      state._surroundRefreshing = false;
    }
  }

  function setSurroundMessage(text) {
    state.surroundMessage = text || '';
    state.surroundMessageAt = Date.now();
    const el = document.querySelector('#surround-card [data-surround-out="message"]');
    if (el) el.textContent = state.surroundMessage;
  }

  function updateSurroundControls() {
    const host = $('#surround-card');
    if (!host) return;
    const busy = !!state.surroundBusy || !!state.audioBusy || !!state.genBusy || !!state.studioBusy;
    const ready = !!(state.surround && state.surround.prepared);
    const pb = (state.surround && state.surround.playback) || {};
    const playing = pb.state === 'playing' || pb.state === 'paused';
    host.querySelectorAll('[data-surround-render]').forEach(function (b) { b.disabled = busy; });
    host.querySelectorAll('[data-surround-export],[data-surround-export24],[data-surround-downmix],[data-surround-play]').forEach(function (b) { b.disabled = busy || !ready; });
    host.querySelectorAll('[data-surround-pause]').forEach(function (b) { b.disabled = busy || !playing; });
    host.querySelectorAll('[data-surround-stop]').forEach(function (b) { b.disabled = busy; });
    host.querySelectorAll('select').forEach(function (s) { s.disabled = busy; });
    const el = host.querySelector('[data-surround-out="message"]');
    if (el) el.textContent = state.surroundMessage || '';
  }

  function updateSurroundDom() {
    const host = $('#surround-card');
    if (!host) return;
    const set = function (slot, text) {
      const el = host.querySelector('[data-surround-out="' + slot + '"]');
      if (el) el.textContent = text;
    };
    const s = state.surround;
    const rep = s && s.report;
    if (rep && rep.frames) {
      const m = rep.metrics || {};
      set('stream', (rep.layout || '5.1') + ' · ' + (rep.channels || 6) + pmL(' кан. · ', ' ch · ') + (Number(rep.frames) / 48000).toFixed(1) + pmL(' с', ' s'));
      set('truepeak', Number(m.true_peak_4x || 0).toFixed(3));
      set('lufs', m.integrated_lufs !== null && m.integrated_lufs !== undefined ? Number(m.integrated_lufs).toFixed(2) + ' LUFS' : '—');
      set('lfe', m.lfe_hf_ratio_db !== null && m.lfe_hf_ratio_db !== undefined ? Number(m.lfe_hf_ratio_db).toFixed(1) + ' dB' : '—');
      const dm = rep.downmix || {};
      set('downmix', dm.peak !== undefined ? pmL('пик ', 'peak ') + Number(dm.peak).toFixed(3) + ' · ' + (dm.integrated_lufs !== null && dm.integrated_lufs !== undefined ? Number(dm.integrated_lufs).toFixed(1) + ' LUFS' : '—') : '—');
    } else {
      set('stream', '—'); set('truepeak', '—'); set('lufs', '—'); set('lfe', '—'); set('downmix', '—');
    }
    const pb = (s && s.playback) || { state: 'idle', output_channels: 6 };
    if (s) {
      const pos = Number(pb.position_seconds || 0).toFixed(1);
      const dur = Number(pb.duration_seconds || 0).toFixed(1);
      set('playback', audioStateLabel(pb.state) + (pb.state === 'playing' || pb.state === 'paused' ? ' · ' + pos + '/' + dur + pmL(' с', ' s') : '') + ' · ' + (pb.output_channels || 6) + pmL(' кан.', ' ch'));
    } else set('playback', '—');
    updateSurroundControls();
  }

  async function renderSurround51() {
    const host = $('#surround-card');
    if (!host || state.surroundBusy || state.audioBusy) return;
    state.surroundBusy = true;
    setSurroundMessage('');
    updateSurroundControls();
    try {
      const source = (host.querySelector('[data-surround-source]') || {}).value || 'song';
      const style = (host.querySelector('[data-surround-style]') || {}).value || 'ocean';
      const mode = (host.querySelector('[data-surround-mode]') || {}).value || 'lydian';
      const duration = parseFloat((host.querySelector('[data-surround-duration]') || {}).value || '8');
      const bass = (host.querySelector('[data-surround-bass]') || {}).value === '1';
      const body = { source: source, seed: 42, duration_seconds: duration, bass_management: bass };
      if (source === 'song') { body.style = style; body.bars = 4; }
      if (source === 'ambient') { body.mode = mode; }
      if (source === 'waiting') { body.urgency = 0.3; }
      await api('/api/audio/surround/render', { method: 'POST', body: body });
      await refreshSurroundStatus(true);
      setSurroundMessage(pmL('5.1 готов', '5.1 ready'));
      updateSurroundDom();
    } catch (err) {
      if (!err.unauthorized) setSurroundMessage(pmL('5.1-рендер не выполнен', '5.1 render failed'));
    } finally {
      state.surroundBusy = false;
      updateSurroundDom();
    }
  }

  async function surroundPlaybackAction(action) {
    if (state.surroundBusy || state.audioBusy) return;
    state.surroundBusy = true;
    setSurroundMessage('');
    updateSurroundControls();
    try {
      await api('/api/audio/surround/' + action, { method: 'POST', body: {} });
      await refreshSurroundStatus(true);
      setSurroundMessage(action === 'play' ? pmL('WASAPI 5.1 запущен', 'WASAPI 5.1 started') : action === 'pause' ? pmL('Пауза 5.1', '5.1 paused') : action === 'resume' ? pmL('Продолжено 5.1', '5.1 resumed') : pmL('5.1 остановлен', '5.1 stopped'));
      updateSurroundDom();
    } catch (err) {
      if (!err.unauthorized) setSurroundMessage(action === 'play' ? pmL('WASAPI 5.1 недоступен на этом устройстве', 'WASAPI 5.1 is unavailable on this device') : pmL('Управление 5.1 недоступно', '5.1 transport is unavailable'));
    } finally {
      state.surroundBusy = false;
      updateSurroundDom();
    }
  }

  async function downloadSurround(kind) {
    if (state.surroundBusy || state.audioBusy) return;
    state.surroundBusy = true;
    setSurroundMessage('');
    updateSurroundControls();
    try {
      let url = '/api/audio/surround/downmix';
      let body = { container: 'wav', format: 'i16' };
      if (kind === 'f32') { url = '/api/audio/surround/export'; body = { format: 'f32' }; }
      else if (kind === 'i24') { url = '/api/audio/surround/export'; body = { format: 'i24' }; }
      const res = await fetch(url, {
        method: 'POST',
        headers: { 'X-DSM-Token': state.token || '', 'Content-Type': 'application/json' },
        body: JSON.stringify(body), cache: 'no-store', credentials: 'omit'
      });
      if (res.status === 401) { sessionExpired(); return; }
      const ctype = (res.headers.get('Content-Type') || '').toLowerCase();
      if (!res.ok || ctype.indexOf('audio/') !== 0) {
        throw new Error('export failed');
      }
      const cd = res.headers.get('Content-Disposition') || '';
      const match = /filename="([^"]+)"/.exec(cd);
      const fallback = kind === 'f32' ? 'surround-5.1-f32.wav' : kind === 'i24' ? 'surround-5.1-i24.wav' : 'surround-downmix.wav';
      const filename = match ? match[1] : fallback;
      const blob = await res.blob();
      const blobUrl = URL.createObjectURL(blob);
      const anchor = document.createElement('a');
      anchor.href = blobUrl; anchor.download = filename;
      document.body.appendChild(anchor); anchor.click(); anchor.remove();
      setTimeout(function () { URL.revokeObjectURL(blobUrl); }, 1500);
      setSurroundMessage(pmL('Сохранено: ', 'Saved: ') + filename + ' (' + blob.size + ' ' + pmL('байт', 'bytes') + ')');
    } catch (err) {
      setSurroundMessage(pmL('Экспорт 5.1 не выполнен', '5.1 export failed'));
    } finally {
      state.surroundBusy = false;
      updateSurroundControls();
    }
  }

  function audioStateLabel(id) {
    const map = {
      idle: pmL('Остановлено', 'Stopped'),
      playing: pmL('Играет', 'Playing'),
      paused: pmL('На паузе', 'Paused'),
      finished: pmL('Завершено', 'Finished'),
      error: pmL('Ошибка', 'Error'),
    };
    return map[id] || '—';
  }

  function setAudioMessage(text) {
    state.audioMessage = text || '';
    const el = document.querySelector('#screen-audio [data-audio-out="message"]');
    if (el) el.textContent = state.audioMessage;
  }

  function audioExportSelection(host) {
    const containerSel = host.querySelector('[data-audio-container]');
    const container = (containerSel && containerSel.value === 'flac') ? 'flac' : 'wav';
    const body = {
      container: container,
      format: (host.querySelector('[data-audio-format]') || {}).value || 'i16',
      rate: parseInt((host.querySelector('[data-audio-rate]') || {}).value || '48000', 10),
      channels: parseInt((host.querySelector('[data-audio-channels]') || {}).value || '2', 10),
    };
    if (container === 'flac') {
      body.bits = parseInt((host.querySelector('[data-audio-bits]') || {}).value || '16', 10);
    }
    return body;
  }

  function updateAudioDom() {
    const host = $('#screen-audio');
    const a = state.audio;
    if (!host || !a) return;
    const src = a.source || {};
    const pb = a.playback || {};
    const loaded = !!a.loaded && !!src.loaded;
    const set = function (slot, text) {
      const el = host.querySelector('[data-audio-out="' + slot + '"]');
      if (el) el.textContent = text;
    };
    set('name', loaded ? (src.name || '—') : pmL('Файл не загружен', 'No file loaded'));
    set('kind', loaded ? String(src.kind || '').toUpperCase() : '—');
    set('duration', loaded ? Number(src.duration_seconds || 0).toFixed(2) + ' s' : '—');
    set('rate', loaded ? String(src.sample_rate || 0) + ' Hz' : '—');
    set('channels', loaded ? String(src.channels || 0) : '—');
    set('state', audioStateLabel(pb.state || 'idle'));
    const v = (src.voices || {});
    const limit = v.limit || 24;
    const peak = (v.peak_active === null || v.peak_active === undefined) ? '—' : String(v.peak_active);
    set('voices', peak + ' / ' + limit);
    set('position', Number(pb.position_seconds || 0).toFixed(2));
    set('volume', Number(pb.volume !== undefined ? pb.volume : 0.8).toFixed(2));

    const busy = !!state.audioBusy;
    const playbackState = String(pb.state || 'idle');
    const active = loaded && (playbackState === 'playing' || playbackState === 'paused');
    const seek = host.querySelector('[data-audio-seek]');
    if (seek && document.activeElement !== seek) {
      const total = Number(pb.duration_seconds || src.duration_seconds || 0);
      seek.max = total > 0 ? String(total) : '1';
      seek.value = String(Math.max(0, Math.min(total || 0, Number(pb.position_seconds || 0))));
    }
    if (seek) seek.disabled = busy || !active;
    const vol = host.querySelector('[data-audio-volume]');
    if (vol && document.activeElement !== vol) {
      const value = Number(pb.volume !== undefined ? pb.volume : 0.8);
      vol.value = String(Math.max(0, Math.min(1.5, value)));
    }
    // Choosing a new source must stay possible before anything is loaded;
    // only the export/render actions depend on a loaded source.
    const containerSel = host.querySelector('[data-audio-container]');
    const container = (containerSel && containerSel.value === 'flac') ? 'flac' : 'wav';
    host.querySelectorAll('[data-audio-opt]').forEach(function (el) {
      el.hidden = el.getAttribute('data-audio-opt') !== container;
    });
    const pickBtn = host.querySelector('[data-audio-pick]');
    if (pickBtn) pickBtn.disabled = busy;
    host.querySelectorAll('[data-audio-export], [data-audio-render]').forEach(function (b) {
      b.disabled = busy || !loaded;
    });
    const exportLabel = host.querySelector('[data-audio-export]');
    if (exportLabel) {
      exportLabel.textContent = container === 'flac'
        ? pmL('Скачать FLAC', 'Download FLAC')
        : pmL('Скачать WAV', 'Download WAV');
    }
    const playBtn = host.querySelector('[data-audio-play]');
    if (playBtn) playBtn.disabled = busy || !loaded || active;
    const pauseBtn = host.querySelector('[data-audio-pause]');
    if (pauseBtn) pauseBtn.disabled = busy || !loaded || playbackState !== 'playing';
    const resumeBtn = host.querySelector('[data-audio-resume]');
    if (resumeBtn) resumeBtn.disabled = busy || !loaded || playbackState !== 'paused';
    const stopBtn = host.querySelector('[data-audio-stop]');
    if (stopBtn) stopBtn.disabled = busy || !active;
    const midiBtn = host.querySelector('[data-audio-midi]');
    if (midiBtn) midiBtn.disabled = busy || !loaded || src.kind !== 'midi';
    const file = host.querySelector('[data-audio-file]');
    if (file) file.disabled = !!state.audioBusy;
    const refresh = host.querySelector('[data-audio-refresh]');
    if (refresh) refresh.disabled = !!state.audioBusy;
    updateMusicControls();
  }

  async function refreshAudioStatus(silent) {
    if (state.audioBusy || state._audioRefreshing) return;
    state._audioRefreshing = true;
    try {
      const data = await api('/api/audio/status');
      if (data && data.audio) { state.audio = data.audio; updateAudioDom(); }
    } catch (err) {
      if (!silent && !err.unauthorized) setAudioMessage(err.message || pmL('Audio Engine недоступен', 'Audio Engine is unavailable'));
    } finally {
      state._audioRefreshing = false;
    }
    if (state.screen === 'audio') { refreshMusicStatus(true); refreshStudioStatus(true); refreshGenerativeStatus(true); refreshSurroundStatus(true); }
  }

  async function refreshGenerativeStatus(silent) {
    if (state._genRefreshing) return;
    state._genRefreshing = true;
    try {
      const pair = await Promise.all([api('/api/audio/ambient/status'), api('/api/audio/waiting/status')]);
      const prev = JSON.stringify([state.ambient, state.waiting]);
      if (pair[0] && pair[0].ambient) state.ambient = pair[0].ambient;
      if (pair[1] && pair[1].waiting) state.waiting = pair[1].waiting;
      if (prev !== JSON.stringify([state.ambient, state.waiting]) || !silent) updateGenerativeDom();
      else updateGenerativeControls();
    } catch (err) {
      if (!silent && !err.unauthorized) setGenMessage(err.message || pmL('Generative-модуль недоступен', 'Generative module is unavailable'));
    } finally {
      state._genRefreshing = false;
    }
  }

  function setGenMessage(text) {
    state.genMessage = text || '';
    state.genMessageAt = Date.now();
    const el = document.querySelector('#generative-card [data-gen-out="message"]');
    if (el) el.textContent = state.genMessage;
  }

  function updateGenerativeControls() {
    const host = $('#generative-card');
    if (!host) return;
    const busy = !!state.genBusy || !!state.audioBusy || !!state.studioBusy;
    host.querySelectorAll('[data-ambient-render]').forEach(function (b) { b.disabled = busy; });
    host.querySelectorAll('[data-waiting-render]').forEach(function (b) { b.disabled = busy; });
    const aReady = !!(state.ambient && state.ambient.prepared);
    const wReady = !!(state.waiting && state.waiting.prepared);
    host.querySelectorAll('[data-ambient-export]').forEach(function (b) { b.disabled = busy || !aReady; });
    host.querySelectorAll('[data-waiting-export]').forEach(function (b) { b.disabled = busy || !wReady; });
    host.querySelectorAll('select').forEach(function (s) { s.disabled = busy; });
    const el = host.querySelector('[data-gen-out="message"]');
    if (el) el.textContent = state.genMessage || '';
  }

  function updateGenerativeDom() {
    const host = $('#generative-card');
    if (!host) return;
    const set = function (slot, text) {
      const el = host.querySelector('[data-gen-out="' + slot + '"]');
      if (el) el.textContent = text;
    };
    const ar = state.ambient && state.ambient.report;
    if (ar && ar.frames) {
      set('ambient', String(ar.mode || '') + ' · ' + (Number(ar.frames) / 48000).toFixed(1) + ' ' + pmL('с', 's') + ' · ' + (ar.layers || 0) + pmL(' слоёв · ', ' layers · ') + (ar.events || 0) + pmL(' событий', ' events'));
      set('ambient_lufs', ar.integrated_lufs !== null && ar.integrated_lufs !== undefined ? Number(ar.integrated_lufs).toFixed(2) + ' LUFS' : '—');
      set('ambient_tp', Number(ar.true_peak_4x || 0).toFixed(3));
    } else { set('ambient', '—'); set('ambient_lufs', '—'); set('ambient_tp', '—'); }
    const wr = state.waiting && state.waiting.report;
    if (wr && wr.frames) {
      set('waiting', Number(wr.bpm || 0).toFixed(1) + ' BPM · ' + (wr.loopable ? pmL('луп', 'loop') : pmL('финал', 'finite')) + ' · ' + (wr.phase_count || 0) + pmL(' фаз · ', ' phases · ') + (wr.events || 0) + pmL(' событий', ' events'));
      set('waiting_lufs', wr.integrated_lufs !== null && wr.integrated_lufs !== undefined ? Number(wr.integrated_lufs).toFixed(2) + ' LUFS' : '—');
      set('waiting_tp', Number(wr.true_peak_4x || 0).toFixed(3));
    } else { set('waiting', '—'); set('waiting_lufs', '—'); set('waiting_tp', '—'); }
    updateGenerativeControls();
  }

  async function renderGenerative(kind) {
    const host = $('#generative-card');
    if (!host || state.genBusy || state.audioBusy) return;
    state.genBusy = true;
    setGenMessage('');
    updateGenerativeControls();
    try {
      let data;
      if (kind === 'ambient') {
        const mode = (host.querySelector('[data-ambient-mode]') || {}).value || 'lydian';
        const dur = parseFloat((host.querySelector('[data-ambient-duration]') || {}).value || '16');
        data = await api('/api/audio/ambient/render', { method: 'POST', body: { seed: 42, mode: mode, duration_seconds: dur, density: 0.35, motion: 0.4, brightness: 0.45, lufs_target: -20 } });
      } else {
        const exp = (host.querySelector('[data-waiting-expected]') || {}).value || '12';
        const urgency = parseFloat((host.querySelector('[data-waiting-urgency]') || {}).value || '0.3');
        const body = { seed: 7, urgency: urgency, max_seconds: 30, lufs_target: -21 };
        if (exp === 'open') { body.open_ended = true; } else { body.expected_seconds = parseFloat(exp); }
        data = await api('/api/audio/waiting/render', { method: 'POST', body: body });
      }
      await refreshGenerativeStatus(true);
      setGenMessage(kind === 'ambient' ? pmL('Эмбиент готов', 'Ambient ready') : pmL('Музыка ожидания готова', 'Waiting music ready'));
      updateGenerativeDom();
    } catch (err) {
      if (!err.unauthorized) setGenMessage(err.message || pmL('Generative-рендер не выполнен', 'Generative render failed'));
    } finally {
      state.genBusy = false;
      updateGenerativeDom();
    }
  }

  async function downloadGenerative(kind) {
    const host = $('#generative-card');
    if (!host || state.genBusy || state.audioBusy) return;
    state.genBusy = true;
    setGenMessage('');
    updateGenerativeControls();
    try {
      const res = await fetch('/api/audio/' + kind + '/export', {
        method: 'POST',
        headers: { 'X-DSM-Token': state.token || '', 'Content-Type': 'application/json' },
        body: JSON.stringify({ container: 'wav', format: 'i16' }), cache: 'no-store', credentials: 'omit'
      });
      if (res.status === 401) { sessionExpired(); return; }
      const ctype = (res.headers.get('Content-Type') || '').toLowerCase();
      if (!res.ok || ctype.indexOf('audio/') !== 0) {
        let msg = pmL('Ошибка экспорта (HTTP ', 'Export failed (HTTP ') + res.status + ')';
        try { const data = await res.json(); if (data && data.error) msg = data.error; } catch (_) {}
        throw new Error(msg);
      }
      const cd = res.headers.get('Content-Disposition') || '';
      const match = /filename="([^"]+)"/.exec(cd);
      const fallback = kind === 'ambient' ? 'ambient-spatial.wav' : 'waiting.wav';
      const filename = match ? match[1] : fallback;
      const blob = await res.blob();
      const url = URL.createObjectURL(blob);
      const anchor = document.createElement('a');
      anchor.href = url; anchor.download = filename;
      document.body.appendChild(anchor); anchor.click(); anchor.remove();
      setTimeout(function () { URL.revokeObjectURL(url); }, 1500);
      setGenMessage(pmL('Сохранено: ', 'Saved: ') + filename + ' (' + blob.size + ' ' + pmL('байт', 'bytes') + ')');
    } catch (err) {
      setGenMessage(err.message || pmL('Экспорт не выполнен', 'Export failed'));
    } finally {
      state.genBusy = false;
      updateGenerativeControls();
    }
  }

  async function refreshStudioStatus(silent) {
    if (state._studioRefreshing) return;
    state._studioRefreshing = true;
    try {
      const data = await api('/api/audio/studio/status');
      if (data && data.studio) {
        const prev = JSON.stringify(state.studio);
        state.studio = data.studio;
        if (prev !== JSON.stringify(state.studio) || !silent) updateStudioDom();
        else updateStudioControls();
      }
    } catch (err) {
      if (!silent && !err.unauthorized) setStudioMessage(err.message || pmL('Studio FX недоступен', 'Studio FX is unavailable'));
    } finally {
      state._studioRefreshing = false;
    }
  }

  function setStudioMessage(text) {
    state.studioMessage = text || '';
    state.studioMessageAt = Date.now();
    const el = document.querySelector('#studio-fx-card [data-studio-out="message"]');
    if (el) el.textContent = state.studioMessage;
  }

  function studioMetrics(r) {
    const rep = r || {};
    const layer = rep.layer || null;
    // Studio status keeps the report under `report`; direct render returns it at top level.
    return rep.report || rep;
  }

  function updateStudioControls() {
    const host = $('#studio-fx-card');
    if (!host) return;
    const busy = !!state.studioBusy || !!state.audioBusy;
    host.querySelectorAll('[data-studio-render]').forEach(function (b) { b.disabled = busy; });
    host.querySelectorAll('[data-studio-export]').forEach(function (b) { b.disabled = busy || !(state.studio && state.studio.prepared); });
    host.querySelectorAll('select').forEach(function (s) { s.disabled = busy; });
    // API `last_error` stays in status/log (not auto-displayed): UI messages
    // are localized explicitly, so English mode never shows raw Russian errors.
    const msg = state.studioMessage || '';
    const el = host.querySelector('[data-studio-out="message"]');
    if (el) el.textContent = msg;
  }

  function updateStudioDom() {
    const host = $('#studio-fx-card');
    if (!host) return;
    const rep = studioMetrics(state.studio);
    const master = (rep && rep.master) || null;
    const post = master && master.post ? master.post : null;
    const pre = master && master.pre ? master.pre : null;
    const set = function (slot, text) {
      const el = host.querySelector('[data-studio-out="' + slot + '"]');
      if (el) el.textContent = text;
    };
    if (rep && master) {
      set('preset', String(rep.fx_preset || '—') + ' · ' + String(rep.style || '') + ' · ' + String(rep.bpm || '') + ' BPM');
      set('lufs', (pre && pre.integrated_lufs !== null && pre.integrated_lufs !== undefined ? Number(pre.integrated_lufs).toFixed(2) : '—') + ' / ' + (post && post.integrated_lufs !== null && post.integrated_lufs !== undefined ? Number(post.integrated_lufs).toFixed(2) : '—') + ' LUFS');
      set('target', master.target_lufs !== null && master.target_lufs !== undefined ? Number(master.target_lufs).toFixed(1) + ' LUFS' : '—');
      set('truepeak', post ? Number(post.true_peak_4x || 0).toFixed(3) : '—');
      set('peak', post ? Number(post.sample_peak || 0).toFixed(3) : '—');
      set('drive', Number(master.drive_gain || 0).toFixed(3) + '×');
      set('tail', rep.fx_tail_frames ? (Number(rep.fx_tail_frames) / 48).toFixed(0) + ' ' + pmL('мс', 'ms') : '—');
      set('render', (Number(rep.render_ms) || 0) + ' ' + pmL('мс', 'ms') + ' · ' + (rep.loop_frames || 0) + pmL(' кадров', ' frames'));
    } else {
      ['preset', 'lufs', 'target', 'truepeak', 'peak', 'drive', 'tail', 'render'].forEach(function (k) { set(k, '—'); });
    }
    updateStudioControls();
  }

  async function renderStudioSong() {
    const host = $('#studio-fx-card');
    if (!host || state.studioBusy || state.audioBusy) return;
    const styleSel = host.querySelector('[data-studio-style]');
    state.studioBusy = true;
    setStudioMessage('');
    updateStudioControls();
    try {
      const data = await api('/api/audio/studio/render', { method: 'POST', body: { style: styleSel ? styleSel.value : 'racer', seed: 7, bars: 8 } });
      if (data && data.studio) state.studio = data.studio;
      setStudioMessage(pmL('Studio-рендер готов: FX и мастер применены', 'Studio render ready: FX and master applied'));
      updateStudioDom();
    } catch (err) {
      if (!err.unauthorized) setStudioMessage(err.message || pmL('Studio-рендер не выполнен', 'Studio render failed'));
    } finally {
      state.studioBusy = false;
      updateStudioDom();
    }
  }

  async function downloadStudioLayer() {
    const host = $('#studio-fx-card');
    if (!host || state.studioBusy || state.audioBusy) return;
    state.studioBusy = true;
    setStudioMessage('');
    updateStudioControls();
    try {
      const res = await fetch('/api/audio/studio/export', {
        method: 'POST',
        headers: { 'X-DSM-Token': state.token || '', 'Content-Type': 'application/json' },
        body: JSON.stringify({ container: 'wav', format: 'i16' }), cache: 'no-store', credentials: 'omit'
      });
      if (res.status === 401) { sessionExpired(); return; }
      const ctype = (res.headers.get('Content-Type') || '').toLowerCase();
      if (!res.ok || ctype.indexOf('audio/') !== 0) {
        let msg = pmL('Ошибка экспорта (HTTP ', 'Export failed (HTTP ') + res.status + ')';
        try { const data = await res.json(); if (data && data.error) msg = data.error; } catch (_) {}
        throw new Error(msg);
      }
      const cd = res.headers.get('Content-Disposition') || '';
      const match = /filename="([^"]+)"/.exec(cd);
      const filename = match ? match[1] : 'studio.wav';
      const blob = await res.blob();
      const url = URL.createObjectURL(blob);
      const anchor = document.createElement('a');
      anchor.href = url; anchor.download = filename;
      document.body.appendChild(anchor); anchor.click(); anchor.remove();
      setTimeout(function () { URL.revokeObjectURL(url); }, 1500);
      setStudioMessage(pmL('Сохранено: ', 'Saved: ') + filename + ' (' + blob.size + ' ' + pmL('байт', 'bytes') + ')');
    } catch (err) {
      setStudioMessage(err.message || pmL('Экспорт Studio не выполнен', 'Studio export failed'));
    } finally {
      state.studioBusy = false;
      updateStudioControls();
    }
  }

  async function refreshMusicStatus(silent) {
    if (state._musicRefreshing) return;
    state._musicRefreshing = true;
    try {
      const data = await api('/api/music/status');
      if (data && data.music) {
        const prevSig = JSON.stringify(state.music);
        state.music = data.music;
        if (prevSig !== JSON.stringify(state.music) || !silent) updateMusicDom();
        else updateMusicControls();
      }
    } catch (err) {
      if (!silent && !err.unauthorized) setMusicMessage(err.message || pmL('Tempo Reader недоступен', 'Tempo Reader is unavailable'));
    } finally {
      state._musicRefreshing = false;
    }
  }

  function setMusicMessage(text) {
    state.musicMessage = text || '';
    state.musicMessageAt = Date.now();
    const el = document.querySelector('#music-tempo-card [data-music-out="message"]');
    if (el) el.textContent = state.musicMessage;
  }

  function musicKeyName(reading) {
    const names = ['C', 'C#', 'D', 'D#', 'E', 'F', 'F#', 'G', 'G#', 'A', 'A#', 'B'];
    const key = reading && reading.key ? reading.key : null;
    if (!key) return '—';
    const tonic = Math.max(0, Math.min(11, parseInt(key.tonic, 10) || 0));
    const mode = String(key.mode || 'major');
    return names[tonic] + ' ' + (mode === 'minor' ? pmL('минор', 'minor') : pmL('мажор', 'major'));
  }

  function updateMusicControls() {
    const host = $('#music-tempo-card');
    if (!host) return;
    const a = state.audio || {};
    const loaded = !!a.loaded && !!(a.source && a.source.loaded);
    const m = state.music || {};
    const hasReading = !!m.reading;
    const hasLayer = !!(m.layer && m.layer.loop_frames);
    const busy = !!state.audioBusy || !!state.musicBusy;
    const setDisabled = function (sel, disabled) {
      host.querySelectorAll(sel).forEach(function (b) { b.disabled = !!disabled; });
    };
    setDisabled('[data-music-analyze]', busy || !loaded);
    setDisabled('[data-music-prepare]', busy || !hasReading);
    setDisabled('[data-music-export]', busy || !hasLayer);
    host.querySelectorAll('select').forEach(function (s) { s.disabled = busy; });
    const msg = state.musicMessage || (m.last_error ? String(m.last_error) : '');
    const mel = host.querySelector('[data-music-out="message"]');
    if (mel) mel.textContent = msg;
    updateDirectorControls();
  }

  function updateMusicDom() {
    const host = $('#music-tempo-card');
    if (!host) return;
    const m = state.music || {};
    const r = m.reading || null;
    const layer = m.layer || null;
    const set = function (slot, text) {
      const el = host.querySelector('[data-music-out="' + slot + '"]');
      if (el) el.textContent = text;
    };
    if (r) {
      const bpmVal = Number(r.bpm);
      const rawVal = Number(r.bpm_raw);
      set('bpm', (Number.isFinite(bpmVal) ? bpmVal.toFixed(2) : '—') + ' BPM' + (Number.isFinite(rawVal) && Math.abs(rawVal - bpmVal) > 0.05 ? pmL(' (сырой ', ' (raw ') + rawVal.toFixed(2) + ')' : ''));
      set('key', musicKeyName(r));
      set('conf', Math.round((Number(r.confidence) || 0) * 100) + '%');
      const lockMap = { locked: pmL('захвачен', 'locked'), tracking: pmL('слежение', 'tracking'), unstable: pmL('нестабилен', 'unstable') };
      set('lock', lockMap[String(r.lock || 'unstable')] || String(r.lock || '—'));
      const nb = Number(r.next_beat_ms), nbar = Number(r.next_bar_ms);
      set('phase', (Number.isFinite(nb) ? Math.round(nb) : '—') + ' / ' + (Number.isFinite(nbar) ? Math.round(nbar) : '—') + ' ' + pmL('мс', 'ms'));
      const g = r.groove || {};
      set('groove', pmL('свинг ', 'swing ') + (Number(g.swing) || 0.5).toFixed(2) + ' · ' + pmL('синкопа ', 'sync ') + Math.round((Number(g.syncopation) || 0) * 100) + '%');
    } else {
      ['bpm', 'key', 'conf', 'lock', 'phase', 'groove'].forEach(function (k) { set(k, '—'); });
    }
    if (layer) {
      const layers = Array.isArray(layer.layers) ? layer.layers.map(function (l) { return l.role + ':' + l.notes; }).join(', ') : '';
      set('layer', String(layer.style || '') + ' · ' + Number(layer.bpm || 0).toFixed(2) + ' BPM · ' + (layer.notes || 0) + pmL(' нот', ' notes') + (layers ? ' (' + layers + ')' : ''));
      const sec = Number(layer.loop_seconds || (layer.audio && layer.audio.loop_seconds) || 0);
      set('loop', sec.toFixed(2) + ' ' + pmL('с', 's') + ' · ' + (layer.loop_frames || 0) + pmL(' кадров', ' frames'));
    } else {
      set('layer', '—');
      set('loop', '—');
    }
    updateMusicControls();
    updateDirectorDom();
  }

  function setDirectorMessage(text) {
    state.mdMessage = text || '';
    state.mdMessageAt = Date.now();
    const el = document.querySelector('#music-director-card [data-md-out="message"]');
    if (el) el.textContent = state.mdMessage;
  }

  function updateDirectorControls() {
    const host = $('#music-director-card');
    if (!host) return;
    const m = state.music || {};
    const a = state.audio || {};
    const loaded = !!a.loaded && !!(a.source && a.source.loaded);
    const hasLayer = !!(m.layer && m.layer.loop_frames);
    const hasAdaptive = !!(m.adaptive && m.adaptive.loop_frames);
    const target = (host.querySelector('[data-md-target]') || {}).value || 'auto';
    const pb = m.playback || {};
    const active = !!pb.active || pb.state === 'playing' || pb.state === 'paused';
    const busy = !!state.musicBusy || !!state.audioBusy;
    const canPlay = target === 'layer' ? hasLayer : target === 'adaptive' ? true : target === 'external' ? loaded : (hasLayer || loaded || true);
    const set = function (sel, disabled) {
      host.querySelectorAll(sel).forEach(function (b) { b.disabled = !!disabled; });
    };
    set('[data-md-state-apply]', busy);
    set('[data-md-prepare-adaptive]', busy);
    set('[data-md-sync]', busy);
    set('[data-md-transition-go]', busy);
    set('[data-md-play]', busy || !canPlay);
    set('[data-md-pause]', busy || !(pb.state === 'playing' || pb.state === 'paused'));
    set('[data-md-resume]', busy || pb.state !== 'paused');
    set('[data-md-stop]', busy || !active);
    host.querySelectorAll('select').forEach(function (s) { s.disabled = busy; });
    const el = host.querySelector('[data-md-out="message"]');
    if (el) el.textContent = state.mdMessage || '';
  }

  function updateDirectorDom() {
    const host = $('#music-director-card');
    if (!host) return;
    const m = state.music || {};
    const set = function (slot, text) {
      const el = host.querySelector('[data-md-out="' + slot + '"]');
      if (el) el.textContent = text;
    };
    const d = m.director || null;
    if (d) {
      set('director', String(d.current || 'silence') + ' → ' + String(d.resolved || 'silence') + ' · ' + (d.auto_transitions ? pmL('авто', 'auto') : pmL('вручную', 'manual')) + ' · ' + (d.switches || 0) + pmL(' перекл.', ' switches'));
      const c = d.claims || {};
      set('claims', pmL('Э: ', 'E: ') + (c.electronika ? '✓' : '—') + ' · ' + pmL('Внешний: ', 'External: ') + (c.external_track ? '✓' : '—') + ' · ' + pmL('Оболочка: ', 'Shell: ') + (c.shell_ambient ? '✓' : '—'));
    } else { set('director', '—'); set('claims', '—'); }
    const pb = m.playback || null;
    if (pb && pb.active) {
      set('playback', audioStateLabel(pb.state) + ' · ' + String(pb.target || '') + ' · ' + Number(pb.position_seconds || 0).toFixed(1) + '/' + Number(pb.loop_seconds || 0).toFixed(1) + pmL(' с', ' s'));
    } else {
      set('playback', audioStateLabel((pb && pb.state) || 'idle'));
    }
    const sy = m.sync || null;
    if (sy) {
      set('sync', String(sy.lock || '—') + ' · ' + String(sy.octave || '—') + ' · ' + String(sy.quantize || '—') + ' · ' + Number(sy.tempo || 0).toFixed(2) + ' BPM' + (sy.last_retuned ? ' · ' + pmL('пересчитано', 'retuned') : ''));
    } else set('sync', '—');
    const ad = m.adaptive || null;
    if (ad) {
      const layers = Array.isArray(ad.layers) ? ad.layers.join('+') : '';
      set('adaptive', String(ad.state || '') + ' · ' + String(ad.style || '') + ' · ' + Number(ad.tempo_bpm || 0).toFixed(2) + ' BPM · ' + layers);
    } else set('adaptive', '—');
    const tr = m.transition || null;
    if (tr) {
      set('transition', String(tr.kind || '') + ' · ' + (tr.beats || 0) + pmL(' долей · ', ' beats · ') + pmL('ожидание ', 'wait ') + Math.round(Number(tr.scheduled_ms || 0)) + pmL(' мс · стем ', ' ms · stem ') + Number(tr.stem_seconds || 0).toFixed(2) + pmL(' с', ' s'));
    } else set('transition', '—');
    updateDirectorControls();
  }

  async function directorAction(path, body) {
    if (state.musicBusy || state.audioBusy) return;
    state.musicBusy = true;
    setDirectorMessage('');
    updateDirectorControls();
    try {
      const data = await api(path, { method: 'POST', body: body || {} });
      if (data && data.music) state.music = data.music;
      updateMusicDom();
      updateDirectorDom();
    } catch (err) {
      if (!err.unauthorized) setDirectorMessage(pmL('Операция MusicDirector не выполнена', 'MusicDirector operation failed'));
    } finally {
      state.musicBusy = false;
      updateMusicDom();
      updateDirectorDom();
    }
  }

  async function musicAction(path, body) {
    if (state.musicBusy || state.audioBusy) return;
    state.musicBusy = true;
    setMusicMessage('');
    updateMusicControls();
    try {
      const data = await api(path, { method: 'POST', body: body || {} });
      if (data && data.music) state.music = data.music;
      updateMusicDom();
    } catch (err) {
      if (!err.unauthorized) setMusicMessage(err.message || pmL('Операция Tempo Reader не выполнена', 'Tempo Reader operation failed'));
    } finally {
      state.musicBusy = false;
      updateMusicDom();
    }
  }

  async function downloadMusicLayer() {
    const host = $('#music-tempo-card');
    if (!host || state.musicBusy || state.audioBusy) return;
    state.musicBusy = true;
    setMusicMessage('');
    updateMusicControls();
    try {
      const res = await fetch('/api/music/export', {
        method: 'POST',
        headers: { 'X-DSM-Token': state.token || '', 'Content-Type': 'application/json' },
        body: JSON.stringify({ container: 'wav', format: 'i16' }), cache: 'no-store', credentials: 'omit'
      });
      if (res.status === 401) { sessionExpired(); return; }
      const ctype = (res.headers.get('Content-Type') || '').toLowerCase();
      if (!res.ok || ctype.indexOf('audio/') !== 0) {
        let msg = pmL('Ошибка экспорта (HTTP ', 'Export failed (HTTP ') + res.status + ')';
        try { const data = await res.json(); if (data && data.error) msg = data.error; } catch (_) {}
        throw new Error(msg);
      }
      const cd = res.headers.get('Content-Disposition') || '';
      const match = /filename="([^"]+)"/.exec(cd);
      const filename = match ? match[1] : 'tempo-layer.wav';
      const blob = await res.blob();
      const url = URL.createObjectURL(blob);
      const anchor = document.createElement('a');
      anchor.href = url; anchor.download = filename;
      document.body.appendChild(anchor); anchor.click(); anchor.remove();
      setTimeout(function () { URL.revokeObjectURL(url); }, 1500);
      setMusicMessage(pmL('Сохранено: ', 'Saved: ') + filename + ' (' + blob.size + ' ' + pmL('байт', 'bytes') + ')');
    } catch (err) {
      setMusicMessage(err.message || pmL('Экспорт слоя не выполнен', 'Layer export failed'));
    } finally {
      state.musicBusy = false;
      updateMusicControls();
    }
  }

  async function audioAction(path, body) {
    if (state.audioBusy) return;
    state.audioBusy = true;
    updateAudioDom();
    try {
      const data = await api(path, { method: 'POST', body: body || {} });
      if (data && data.audio) state.audio = data.audio;
      updateAudioDom();
    } catch (err) {
      if (!err.unauthorized) setAudioMessage(err.message || pmL('Операция не выполнена', 'Operation failed'));
    } finally {
      state.audioBusy = false;
      if (state.audio) updateAudioDom();
    }
  }

  async function uploadAudioFile(file) {
    if (!file || state.audioBusy) return;
    state.audioBusy = true;
    setAudioMessage('');
    updateAudioDom();
    try {
      const res = await fetch('/api/audio/load', {
        method: 'POST',
        headers: { 'X-DSM-Token': state.token || '', 'X-DSM-Audio-Name': encodeURIComponent(file.name || 'audio') },
        body: file, cache: 'no-store', credentials: 'omit'
      });
      if (res.status === 401) { sessionExpired(); return; }
      let data = null;
      try { data = await res.json(); } catch (_) { data = null; }
      if (!res.ok || !data || data.ok === false) {
        throw new Error((data && data.error) || (pmL('Ошибка загрузки (HTTP ', 'Load failed (HTTP ') + res.status + ')'));
      }
      if (data.audio) state.audio = data.audio;
      state.music = null;
      setMusicMessage('');
      updateAudioDom();
    } catch (err) {
      setAudioMessage(err.message || pmL('Не удалось загрузить аудио', 'Failed to load audio'));
    } finally {
      state.audioBusy = false;
      if (state.audio) updateAudioDom();
      updateMusicControls();
      refreshMusicStatus(true);
    }
  }

  async function downloadAudio(kind) {
    const host = $('#screen-audio');
    if (!host || state.audioBusy) return;
    state.audioBusy = true;
    updateAudioDom();
    try {
      let res;
      if (kind === 'midi') {
        res = await fetch('/api/audio/export-midi', {
          method: 'POST', headers: { 'X-DSM-Token': state.token || '', 'Content-Type': 'application/json' },
          body: '{}', cache: 'no-store', credentials: 'omit'
        });
      } else {
        const body = audioExportSelection(host);
        res = await fetch('/api/audio/export', {
          method: 'POST',
          headers: { 'X-DSM-Token': state.token || '', 'Content-Type': 'application/json' },
          body: JSON.stringify(body), cache: 'no-store', credentials: 'omit'
        });
      }
      if (res.status === 401) { sessionExpired(); return; }
      const ctype = (res.headers.get('Content-Type') || '').toLowerCase();
      if (!res.ok || ctype.indexOf('audio/') !== 0) {
        let msg = pmL('Ошибка экспорта (HTTP ', 'Export failed (HTTP ') + res.status + ')';
        try { const data = await res.json(); if (data && data.error) msg = data.error; } catch (_) {}
        throw new Error(msg);
      }
      const cd = res.headers.get('Content-Disposition') || '';
      const match = /filename="([^"]+)"/.exec(cd);
      const wantFlac = kind !== 'midi' && (host.querySelector('[data-audio-container]') || {}).value === 'flac';
      const filename = match ? match[1] : (kind === 'midi' ? 'audio.mid' : (wantFlac ? 'audio.flac' : 'audio.wav'));
      const blob = await res.blob();
      const url = URL.createObjectURL(blob);
      const anchor = document.createElement('a');
      anchor.href = url; anchor.download = filename;
      document.body.appendChild(anchor); anchor.click(); anchor.remove();
      setTimeout(function () { URL.revokeObjectURL(url); }, 1500);
      setAudioMessage(pmL('Сохранено: ', 'Saved: ') + filename + ' (' + blob.size + ' ' + pmL('байт', 'bytes') + ')');
    } catch (err) {
      setAudioMessage(err.message || pmL('Экспорт не выполнен', 'Export failed'));
    } finally {
      state.audioBusy = false;
      if (state.audio) updateAudioDom();
    }
  }

  function onAudioClick(e) {
    const host = $('#screen-audio');
    if (!host || !host.contains(e.target)) return;
    const act = e.target.closest('[data-audio-pick],[data-audio-play],[data-audio-pause],[data-audio-resume],[data-audio-stop],[data-audio-export],[data-audio-render],[data-audio-midi],[data-audio-refresh],[data-music-analyze],[data-music-prepare],[data-music-export],[data-md-state-apply],[data-md-prepare-adaptive],[data-md-play],[data-md-pause],[data-md-resume],[data-md-stop],[data-md-sync],[data-md-transition-go],[data-studio-render],[data-studio-export],[data-ambient-render],[data-ambient-export],[data-waiting-render],[data-waiting-export],[data-surround-render],[data-surround-export],[data-surround-export24],[data-surround-downmix],[data-surround-play],[data-surround-pause],[data-surround-stop]');
    if (!act) return;
    if (act.hasAttribute('data-md-state-apply')) {
      const st = (host.querySelector('[data-md-state]') || {}).value || 'game';
      directorAction('/api/music/state', { state: st });
      return;
    }
    if (act.hasAttribute('data-md-prepare-adaptive')) {
      const style = (host.querySelector('[data-md-style]') || {}).value || 'racer';
      const st = (host.querySelector('[data-md-state]') || {}).value || 'game';
      directorAction('/api/music/prepare', { adaptive: true, style: style, state: st, seed: 42 });
      return;
    }
    if (act.hasAttribute('data-md-play')) {
      const app = (state.config && state.config.app) || {};
      const target = (host.querySelector('[data-md-target]') || {}).value || 'auto';
      const st = (host.querySelector('[data-md-state]') || {}).value || 'game';
      const rawVol = Number(app.music_volume);
      const vol = Math.max(0, Math.min(2, (Number.isFinite(rawVol) ? rawVol : 80) / 100));
      const gain = Number.isFinite(Number(app.music_layer_gain)) ? Math.max(0, Math.min(1, Number(app.music_layer_gain))) : 0.75;
      directorAction('/api/music/play', { target: target, state: st, volume: vol, layer_gain: gain, auto_transitions: app.music_auto_transitions !== false });
      return;
    }
    if (act.hasAttribute('data-md-pause')) { directorAction('/api/music/pause', {}); return; }
    if (act.hasAttribute('data-md-resume')) { directorAction('/api/music/resume', {}); return; }
    if (act.hasAttribute('data-md-stop')) { directorAction('/api/music/stop', {}); return; }
    if (act.hasAttribute('data-md-sync')) {
      const app = (state.config && state.config.app) || {};
      const lock = (host.querySelector('[data-md-lock]') || {}).value || 'follow';
      const octave = (host.querySelector('[data-md-octave]') || {}).value || 'auto';
      const quantize = (host.querySelector('[data-md-quantize]') || {}).value || 'bar';
      const body = { lock: lock, octave: octave, quantize: quantize, align: 'downbeat', auto_transitions: app.music_auto_transitions !== false };
      directorAction('/api/music/sync', body);
      return;
    }
    if (act.hasAttribute('data-md-transition-go')) {
      const kind = (host.querySelector('[data-md-transition]') || {}).value || 'riser';
      const quantize = (host.querySelector('[data-md-quantize]') || {}).value || 'bar';
      directorAction('/api/music/transition', { kind: kind, beats: 4, quantize: quantize });
      return;
    }
    if (act.hasAttribute('data-surround-render')) { renderSurround51(); return; }
    if (act.hasAttribute('data-surround-export')) { downloadSurround('f32'); return; }
    if (act.hasAttribute('data-surround-export24')) { downloadSurround('i24'); return; }
    if (act.hasAttribute('data-surround-downmix')) { downloadSurround('downmix'); return; }
    if (act.hasAttribute('data-surround-play')) { surroundPlaybackAction('play'); return; }
    if (act.hasAttribute('data-surround-pause')) { surroundPlaybackAction('pause'); return; }
    if (act.hasAttribute('data-surround-stop')) { surroundPlaybackAction('stop'); return; }
    if (act.hasAttribute('data-ambient-render')) { renderGenerative('ambient'); return; }
    if (act.hasAttribute('data-ambient-export')) { downloadGenerative('ambient'); return; }
    if (act.hasAttribute('data-waiting-render')) { renderGenerative('waiting'); return; }
    if (act.hasAttribute('data-waiting-export')) { downloadGenerative('waiting'); return; }
    if (act.hasAttribute('data-studio-render')) { renderStudioSong(); return; }
    if (act.hasAttribute('data-studio-export')) { downloadStudioLayer(); return; }
    if (act.hasAttribute('data-music-analyze')) { state.musicMessage = ''; musicAction('/api/music/analyze', {}); return; }
    if (act.hasAttribute('data-music-prepare')) {
      const styleSel = host.querySelector('[data-music-style]');
      const layersSel = host.querySelector('[data-music-layers]');
      const body = {};
      if (styleSel && styleSel.value && styleSel.value !== 'auto') body.style = styleSel.value;
      if (layersSel && layersSel.value) body.layers = [layersSel.value];
      musicAction('/api/music/prepare', body);
      return;
    }
    if (act.hasAttribute('data-music-export')) { downloadMusicLayer(); return; }
    if (act.hasAttribute('data-audio-pick')) { const input = host.querySelector('[data-audio-file]'); if (input) input.click(); return; }
    if (act.hasAttribute('data-audio-play')) { setAudioMessage(''); audioAction('/api/audio/play', {}); return; }
    if (act.hasAttribute('data-audio-pause')) { audioAction('/api/audio/pause', {}); return; }
    if (act.hasAttribute('data-audio-resume')) { audioAction('/api/audio/resume', {}); return; }
    if (act.hasAttribute('data-audio-stop')) { audioAction('/api/audio/stop', {}); return; }
    if (act.hasAttribute('data-audio-export')) { downloadAudio('wav'); return; }
    if (act.hasAttribute('data-audio-midi')) { downloadAudio('midi'); return; }
    if (act.hasAttribute('data-audio-refresh')) { refreshAudioStatus(false); return; }
    if (act.hasAttribute('data-audio-render')) {
      const body = audioExportSelection(host);
      state.audioBusy = true; updateAudioDom();
      api('/api/audio/render', { method: 'POST', body: body }).then(function (resp) {
        if (resp && resp.audio) state.audio = resp.audio;
        const meta = (resp && resp.export) || {};
        setAudioMessage(pmL('Рендер: ', 'Rendered: ') + (meta.bytes || 0) + ' ' + pmL('байт, ', 'bytes, ') + (meta.rate || 0) + ' Hz, ' + (meta.channels || 0) + ' ' + pmL('кан.', 'ch') + (body.container === 'flac' ? ', FLAC ' + body.bits + ' ' + pmL('бит', 'bit') : ', ' + String(meta.format || 'i16').toUpperCase()));
        updateAudioDom();
      }).catch(function (err) {
        if (!err.unauthorized) setAudioMessage(err.message || pmL('Рендер не выполнен', 'Render failed'));
      }).finally(function () {
        state.audioBusy = false;
        if (state.audio) updateAudioDom();
      });
    }
  }

  function onAudioChange(e) {
    const host = $('#screen-audio');
    if (!host || !host.contains(e.target)) return;
    const t = e.target;
    if (t.matches('[data-audio-file]')) {
      const file = t.files && t.files[0];
      if (file) uploadAudioFile(file);
      t.value = '';
      return;
    }
    if (t.matches('[data-audio-container]')) {
      updateAudioDom();
      return;
    }
    if (t.matches('[data-audio-volume]')) {
      const value = parseFloat(t.value);
      if (Number.isFinite(value)) audioAction('/api/audio/volume', { volume: value });
      return;
    }
    if (t.matches('[data-audio-seek]')) {
      const value = parseFloat(t.value);
      if (Number.isFinite(value)) audioAction('/api/audio/seek', { seconds: value });
    }
  }

  function onAudioInput(e) {
    const host = $('#screen-audio');
    if (!host || !host.contains(e.target)) return;
    const t = e.target;
    if (t.matches('[data-audio-volume]')) {
      const out = host.querySelector('[data-audio-out="volume"]');
      if (out) out.textContent = Number(parseFloat(t.value) || 0).toFixed(2);
    } else if (t.matches('[data-audio-seek]')) {
      const out = host.querySelector('[data-audio-out="position"]');
      if (out) out.textContent = Number(parseFloat(t.value) || 0).toFixed(2);
    }
  }

  /* ---------------------------------------------------------------------- *
   *  Navigation
   * ---------------------------------------------------------------------- */
  function go(screen, opts) {
    opts = opts || {};
    if (!SCREENS[screen]) screen = 'gamepad';
    const mode = uiMode();
    const psVariant = uiVariant() === 'playstation';
    if (!psVariant) {
      if (mode === 'simple' && screen !== 'simple' && screen !== 'about' && screen !== 'electronika') {
        if (state.config) state.advScreen = screen;
        screen = 'simple';
      } else if (mode === 'advanced' && screen === 'simple') {
        screen = state.advScreen || 'gamepad';
        if (screen === 'simple' || !SCREENS[screen]) screen = 'gamepad';
      }
      if (mode === 'advanced' && screen !== 'simple' && state.booted) state.advScreen = screen;
    } else if (screen !== 'simple' && state.booted) {
      state.advScreen = screen;
    }
    if (state.keyCapture) cancelCapture();
    state.screen = screen;
    $$('#nav .nav-item').forEach(function (b) {
      const on = b.dataset.nav === screen;
      b.classList.toggle('is-active', on);
      if (on) b.setAttribute('aria-current', 'page'); else b.removeAttribute('aria-current');
    });
    // RC9.8: on narrow horizontal nav keep the active item reachable in view.
    const navBar = $('#nav'), activeNavItem = $('#nav .nav-item.is-active');
    if (navBar && activeNavItem && window.innerWidth <= 1080 && navBar.scrollWidth > navBar.clientWidth + 2) {
      const targetLeft = Math.max(0, activeNavItem.offsetLeft - (navBar.clientWidth - activeNavItem.offsetWidth) / 2);
      try { navBar.scrollTo({ left: targetLeft, behavior: prefersReducedMotion() ? 'auto' : 'smooth' }); }
      catch (_) { navBar.scrollLeft = targetLeft; }
    }
    $$('.screen').forEach(function (s) { s.classList.toggle('is-active', s.dataset.screen === screen); });
    setText($('#hdr-title'), SCREENS[screen].title);
    setText($('#hdr-subtitle'), SCREENS[screen].subtitle);
    // About shows the full version/edition block in the hero; hide the duplicate header chip there.
    const hdrVer = $('#hdr-version');
    if (hdrVer) hdrVer.style.visibility = screen === 'about' ? 'hidden' : '';
    renderScreen(screen, opts);
    if (window.Electronika && typeof window.Electronika.setActive === 'function') {
      window.Electronika.setActive(screen === 'electronika');
    }
    syncElectronikaCapture();
    if (screen === 'electronika') pushElectronikaPad();
    renderBanners();
    manageLogPolling();
    if (!opts.keepScroll) { try { window.scrollTo({ top: 0, behavior: 'auto' }); } catch (_) { window.scrollTo(0, 0); } }
    if (state.booted) syncDisplayUi(true);
    if (opts.scrollInspector) scrollToInspector();
    if (window.PSShell && typeof window.PSShell.onScreenChange === 'function') {
      try { window.PSShell.onScreenChange(screen, opts); } catch (_) { /* ignore */ }
    }
  }

  function renderScreen(screen, opts) {
    if (!state.booted || !state.config) return;
    if (screen !== 'audio') stopAudioPolling();
    if (screen !== 'gamepad' && state.macroRec && state.macroRec.active) stopMacroRecording({ silent: true });
    if (screen === 'simple') {
      renderSimpleScreen();
    } else if (screen === 'gamepad') {
      applyPadShape(false);
      updateGamepadHeader();
      renderPadTags();
      renderPadExtra();
      renderInspector();
      renderRecMini();
      updateLiveDom();
    } else if (screen === 'profiles') {
      renderProfiles();
    } else if (screen === 'recommendations') {
      updateRecContext();
      renderRecList();
    } else if (screen === 'overlay') {
      renderOverlayScreen();
    } else if (screen === 'system') {
      renderSystemScreen();
    } else if (screen === 'logs') {
      renderLogs();
      fetchLogs(false);
    } else if (screen === 'about') {
      renderAboutScreen();
    } else if (screen === 'audio') {
      renderAudioScreen();
    } else if (screen === 'electronika') {
      renderElectronikaScreen();
    }
  }

  function scrollToInspector() {
    const insp = $('#inspector'); if (!insp) return;
    try { insp.scrollIntoView({ behavior: prefersReducedMotion() ? 'auto' : 'smooth', block: 'nearest' }); }
    catch (_) { try { insp.scrollIntoView(); } catch (__) {} }
  }

  /* ====================================================================== *
   *  GAMEPAD SCREEN
   * ====================================================================== */
  function renderPadTags() {
    const advHost = $('#pad-tags');
    const simpleHost = document.querySelector('#simple-pad-wrap .pad-tags');
    if (!advHost && !simpleHost) return;
    const p = activeProfile();
    const parts = [];
    Object.keys(PAD_TAGS).forEach(function (src) {
      const cfg = PAD_TAGS[src];
      const action = getBinding(p, src);
      const dis = action.type === 'disabled';
      const title = sourceLabel(src) + ': ' + describeAction(action);
      const cls = 'pad-tag' + (dis ? ' is-empty' : '') + (state.selectedSource === src ? ' is-selected' : '');
      parts.push('<button type="button" class="' + cls + '" data-source="' + escAttr(src) + '" tabindex="-1" aria-hidden="true" title="' + escAttr(title) + '">' +
        (cfg.prefix ? '<b>' + cfg.prefix + '</b>' : '') + '<span>' + esc(shortAction(action)) + '</span></button>');
    });
    const html = parts.join('');
    if (advHost) advHost.innerHTML = html;
    if (simpleHost) simpleHost.innerHTML = html;
    renderPadBaseStrip();
  }

  function renderPadBaseStrip() {
    const host = $('#pad-base-strip'); if (!host) return;
    const p = activeProfile(); if (!p) return;
    const item = function (key, label) {
      return '<span class="pbs-item"><b>' + esc(key) + '</b> ' + esc(label) + '</span>';
    };
    // Face-button bindings are already shown as tags over the pad; the strip
    // below only carries the □ layer hint (plus the browser gesture note).
    const parts = [];
    const sq = getBinding(p, 'square');
    parts.push('<span class="pbs-item"><b>□</b> ' + (sq.type === 'disabled' ? 'слой команд: <b>□ + кнопка</b>' : (esc(shortAction(sq)) + ' · слой команд')) + '</span>');
    if (p.kind === 'browser') parts.push('<span class="pbs-item pbs-gesture"><b>□ + левый стик</b> — жесты в браузере</span>');
    host.innerHTML = parts.join('');
  }

  function renderPadExtra() {
    const host = $('#pad-extra'); if (!host) return;
    const list = sourcesList().filter(function (s) { return !PAD_TAGS[s.id]; });
    if (!list.length) { host.hidden = true; host.innerHTML = ''; return; }
    host.hidden = false;
    const p = activeProfile();
    const chords = list.filter(function (s) { return s.id.indexOf('square+') === 0; });
    const active = chords.filter(function (s) { return getBinding(p, s.id).type !== 'disabled'; });
    const shown = active.slice(0, 6);
    const parts = ['<span class="extra-label">Слой □</span>'];
    if (!shown.length) {
      parts.push('<button type="button" class="extra-chip is-empty' + (state.selectedSource === 'square' ? ' is-selected' : '') +
        '" data-source="square" title="Слой □: удерживайте □ и нажмите кнопку — сработает её □-действие"><span class="extra-name">□ + кнопка</span><span class="extra-act">слой команд</span></button>');
    } else {
      shown.forEach(function (s) {
        const action = getBinding(p, s.id);
        const cls = 'extra-chip' + (state.selectedSource === s.id ? ' is-selected' : '');
        parts.push('<button type="button" class="' + cls + '" data-source="' + escAttr(s.id) + '" title="' + escAttr(s.label + ': ' + describeAction(action)) + '">' +
          '<span class="extra-name">' + esc(s.label) + '</span><span class="extra-act">' + esc(shortAction(action)) + '</span></button>');
      });
      if (active.length > shown.length) {
        parts.push('<button type="button" class="extra-chip extra-more" data-source="square" title="Показать все комбинации слоя □"><span class="extra-name">Ещё ' + (active.length - shown.length) + '</span><span class="extra-act">все □</span></button>');
      }
      parts.push('<button type="button" class="extra-chip extra-more' + (state.selectedSource === 'square' ? ' is-selected' : '') + '" data-source="square" title="Настроить слой □"><span class="extra-name">Настроить □</span></button>');
    }
    host.innerHTML = parts.join('');
  }

  function changesChipsHtml(changes) {
    if (!Array.isArray(changes) || !changes.length) return '';
    return '<div class="rec-mini-changes">' + changes.map(function (c) {
      const src = (c && (c.label || sourceLabel(c.source))) || '';
      const from = (c && c.from) || 'Ничего';
      const to = (c && c.to) || 'Ничего';
      return '<span class="change-chip"><span class="cc-source">' + esc(src) + '</span><span class="cc-from">' + esc(from) + '</span>' + ICON.arrow +
        '<span class="cc-to' + (to === 'Ничего' ? ' is-empty' : '') + '">' + esc(to) + '</span></span>';
    }).join('') + '</div>';
  }

  function applyButtonHtml(rec, big) {
    const busy = state.recBusyId === rec.id;
    const disabled = busy || (state.recBusyId && state.recBusyId !== rec.id);
    return '<button type="button" class="btn btn-primary' + (big ? '' : ' btn-sm') + '" data-apply-rec="' + escAttr(rec.id) + '"' + (disabled ? ' disabled' : '') + '>' + (busy ? 'Применяем…' : 'Применить') + '</button>';
  }

  function renderRecMini() {
    const host = $('#rec-mini'); if (!host) return;
    const recs = Array.isArray(state.recommendations) ? state.recommendations : [];
    if (!recs.length) { host.hidden = true; host.innerHTML = ''; return; }
    host.hidden = false;
    host.innerHTML = '<div class="rec-mini-head">' + ICON.violet + '<span>Рекомендация для текущего окна</span></div>' +
      recs.map(function (r) {
        return '<div class="rec-mini-item"><div class="rec-mini-main">' +
          '<p class="rec-mini-title">' + esc(r.title || 'Рекомендация') + '</p>' +
          (r.description ? '<p class="rec-mini-desc">' + esc(r.description) + '</p>' : '') +
          changesChipsHtml(r.changes) +
          '</div><div class="rec-mini-action">' +
          (r.applied ? '<span class="applied-badge">' + ICON.check + 'Применено</span>' : applyButtonHtml(r, false)) +
          '</div></div>';
      }).join('');
  }

  /* ---------- Selection ---------- */
  function selectSource(src, opts) {
    opts = opts || {};
    if (!src) return;
    if (state.keyCapture) stopCapture();
    if (state.macroRec && state.macroRec.active && state.macroRec.source !== src) stopMacroRecording({ silent: true });
    state.captureError = '';
    state.launchDraftSrc = null;
    if (state.selectedSource !== src) {
      state.selectedSource = src;
      state.inspectorPending = false;
      renderInspector();
    }
    if (opts.scroll) scrollToInspector();
  }
  function syncPadSelection() {
    $$('#pad-wrap .pad-zone').forEach(function (z) { z.classList.toggle('is-selected', z.dataset.source === state.selectedSource); });
    $$('#pad-tags .pad-tag').forEach(function (t) { t.classList.toggle('is-selected', t.dataset.source === state.selectedSource); });
    $$('#pad-extra .extra-chip').forEach(function (t) { t.classList.toggle('is-selected', t.dataset.source === state.selectedSource); });
  }

  /* ---------- Inspector ---------- */
  function updateActionBadge(action) {
    const badge = $('#insp-action-badge'); if (!badge) return;
    badge.textContent = describeAction(action);
    badge.dataset.type = (action && action.type) || 'disabled';
  }
  function updateResetBtn(action) {
    const b = $('#inspector [data-insp="reset"]'); if (!b) return;
    b.disabled = !activeProfile() || !action || action.type === 'disabled';
  }
  function refreshBindingDisplays() {
    renderPadTags();
    renderPadExtra();
    const p = activeProfile();
    const a = getBinding(p, state.selectedSource);
    updateActionBadge(a);
    updateResetBtn(a);
  }

  // Manual key controls live in the collapsible "Другие действия" section;
  // the primary recorder is the big "press a key or a combo of up to 3 keys"
  // button rendered by actionBodyInnerHtml().
  function keyManualBodyHtml(action) {
    const vk = Number(action.vk) || 0;
    const mods = Array.isArray(action.mods) ? action.mods : [];
    const modBtns = [['ctrl', 'Ctrl'], ['shift', 'Shift'], ['alt', 'Alt'], ['win', 'Win']].map(function (m) {
      return '<label class="mod-check"><input type="checkbox" data-insp-mod="' + m[0] + '"' + (mods.indexOf(m[0]) >= 0 ? ' checked' : '') + '><span>' + m[1] + '</span></label>';
    }).join('');
    return '' +
      '<div class="insp-grid2">' +
        '<label class="mini-field"><span>Частая клавиша</span><select class="select select-sm" data-insp="key-select">' + keyOptionsHtml(vk) + '</select></label>' +
        '<div class="mini-field"><span>Клавиша сейчас</span><div class="readonly-pill"><span data-key-readout>' + esc(keyName(vk)) + '</span><span class="muted">VK <span data-key-vk>' + (vk || '—') + '</span></span></div></div>' +
      '</div>' +
      '<div class="mods-row" role="group" aria-label="Модификаторы">' + modBtns + '</div>' +
      '<p class="hint">Ручной выбор нужен для сочетаний, которые браузер забирает себе (Ctrl+W, Alt+F4, Win+…): выберите клавишу и модификаторы. Всего в сочетании до трёх клавиш.</p>' +
      '<label class="switch-row"><span class="switch switch-sm"><input type="checkbox" data-insp="repeat"' + (action.repeat ? ' checked' : '') + '><span class="switch-track"></span></span>' +
        '<span class="switch-copy"><b>Повторять при удержании</b><small>Клавиша повторяется, пока вы держите кнопку геймпада.</small></span></label>';
  }

  function macroBodyHtml(action) {
    const steps = Array.isArray(action.steps) ? action.steps : [];
    const rec = !!(state.macroRec && state.macroRec.active && state.macroRec.source === state.selectedSource);
    const modDefs = [['ctrl', 'Ctrl'], ['shift', 'Shift'], ['alt', 'Alt'], ['win', 'Win']];
    const rows = steps.map(function (st, i) {
      const hold = clampInt(num(st.hold_ms, 0), 0, MACRO_HOLD_MAX);
      const pause = clampInt(num(st.pause_ms, 0), 0, MACRO_PAUSE_MAX);
      const cur = rec && i === steps.length - 1;
      return '<li class="macro-step' + (cur ? ' is-current' : '') + '">' +
        '<span class="macro-idx" aria-hidden="true">' + (i + 1) + '</span>' +
        '<span class="macro-combo" title="' + escAttr('Шаг ' + (i + 1) + ': ' + macroStepLabel(st)) + '">' + esc(macroStepLabel(st)) + (cur ? ' <em class="macro-live">●</em>' : '') + '</span>' +
        '<label class="macro-num"><span>Удерж.</span><input type="number" class="input input-num input-num-xs" min="0" max="' + MACRO_HOLD_MAX + '" step="10" value="' + hold + '" data-insp="macro-hold" data-idx="' + i + '" aria-label="Удержание шага ' + (i + 1) + ', мс"><span>мс</span></label>' +
        '<label class="macro-num"><span>Пауза</span><input type="number" class="input input-num input-num-xs" min="0" max="' + MACRO_PAUSE_MAX + '" step="10" value="' + pause + '" data-insp="macro-pause" data-idx="' + i + '" aria-label="Пауза после шага ' + (i + 1) + ', мс"><span>мс</span></label>' +
        '<button type="button" class="btn btn-ghost btn-sm macro-move" data-insp="macro-up" data-idx="' + i + '"' + (i === 0 ? ' disabled' : '') + ' aria-label="Переместить шаг ' + (i + 1) + ' выше" title="Выше">↑</button>' +
        '<button type="button" class="btn btn-ghost btn-sm macro-move" data-insp="macro-down" data-idx="' + i + '"' + (i === steps.length - 1 ? ' disabled' : '') + ' aria-label="Переместить шаг ' + (i + 1) + ' ниже" title="Ниже">↓</button>' +
        '<button type="button" class="btn btn-ghost btn-sm macro-del" data-insp="macro-del" data-idx="' + i + '" aria-label="Удалить шаг ' + (i + 1) + '" title="Удалить шаг">×</button></li>';
    }).join('');
    const bar = rec
      ? '<span class="macro-rec" role="status"><span class="macro-rec-dot" aria-hidden="true"></span>● Запись…</span>' +
        '<button type="button" class="btn btn-danger-soft btn-sm" data-insp="macro-stop">Остановить</button>'
      : '<button type="button" class="btn btn-doom btn-sm" data-insp="macro-record">' + (steps.length ? 'Записать заново' : 'Записать') + '</button>' +
        (steps.length ? '<button type="button" class="btn btn-ghost btn-sm" data-insp="macro-clear">Очистить</button>' : '');
    const manual = !rec
      ? '<details class="macro-manual"><summary>Добавить шаг вручную</summary>' +
          '<div class="macro-add-row">' +
            '<select class="select select-sm" data-insp="macro-add-key" aria-label="Клавиша нового шага">' + keyOptionsHtml(0) + '</select>' +
            '<span class="macro-mods" role="group" aria-label="Модификаторы нового шага">' + modDefs.map(function (m) {
              return '<label class="mod-check"><input type="checkbox" data-insp-add-mod="' + m[0] + '"><span>' + m[1] + '</span></label>';
            }).join('') + '</span>' +
            '<button type="button" class="btn btn-soft btn-sm" data-insp="macro-add">Добавить шаг</button>' +
          '</div>' +
          '<p class="hint">Пригодится для сочетаний, которые браузер забирает себе (Ctrl+W, Alt+F4, Win+…): выберите клавишу и модификаторы. Удержание и паузу можно поправить в списке шагов.</p>' +
        '</details>'
      : '';
    return '<div class="macro-box' + (rec ? ' is-recording' : '') + '" role="group" aria-label="Редактор макроса">' +
      '<div class="macro-bar">' + bar + '<span class="macro-count" aria-live="polite">' + steps.length + ' / ' + MAX_MACRO_STEPS + '</span></div>' +
      '<p class="hint">' + (rec
        ? 'Нажимайте клавиши или сочетания — паузы между ними сохраняются. <kbd>Esc</kbd> без модификаторов — остановить запись. Клавиши не отправляются в Windows, запись идёт только здесь.'
        : 'До ' + MAX_MACRO_STEPS + ' шагов; удержание шага ≤ ' + MACRO_HOLD_MAX + ' мс, пауза ≤ ' + MACRO_PAUSE_MAX + ' мс, весь макрос ≤ ' + Math.round(MACRO_TOTAL_MAX / 1000) + ' с. Шаги можно менять местами (↑/↓) и удалять; «Записать заново» начинает новую запись с чистого листа. В Windows шаги проигрываются по очереди по кнопке геймпада; клики и курсор остаются обычными действиями.') + '</p>' +
      (state.captureError ? '<div class="field-error" role="alert">' + esc(state.captureError) + '</div>' : '') +
      (steps.length ? '<ol class="macro-steps">' + rows + '</ol>' : '<div class="macro-empty">Пока пусто — нажмите «Записать» и введите последовательность клавиш.</div>') +
      manual +
      '<div class="macro-opts">' +
        '<label class="switch-row"><span class="switch switch-sm"><input type="checkbox" data-insp="macro-repeat"' + (action.repeat ? ' checked' : '') + '><span class="switch-track"></span></span>' +
          '<span class="switch-copy"><b>Повторять при удержании</b><small>После паузы макрос запускается снова, пока кнопка геймпада зажата.</small></span></label>' +
        '<label class="switch-row"><span class="switch switch-sm"><input type="checkbox" data-insp="macro-cancel"' + (action.cancel_on_release ? ' checked' : '') + '><span class="switch-track"></span></span>' +
          '<span class="switch-copy"><b>Останавливать при отпускании</b><small>Отпустили кнопку — макрос сразу прекращается, а нажатые им клавиши поднимаются. Для □-комбинаций действует всегда.</small></span></label>' +
      '</div>' +
    '</div>';
  }

  function setMacroSteps(action, steps) {
    action.steps = steps.slice(0, MAX_MACRO_STEPS).map(function (s) {
      return { vk: Number(s.vk) || 0, mods: Array.isArray(s.mods) ? s.mods.slice() : [], hold_ms: clampInt(num(s.hold_ms, 0), 0, MACRO_HOLD_MAX), pause_ms: clampInt(num(s.pause_ms, 0), 0, MACRO_PAUSE_MAX) };
    });
  }
  function stopMacroRecording(opts) {
    if (!state.macroRec || !state.macroRec.active) return;
    window.removeEventListener('keydown', onMacroKeyDown, true);
    window.removeEventListener('keyup', onMacroKeyUp, true);
    window.removeEventListener('blur', onMacroBlur);
    state.macroRec.active = false;
    state.macroRec.source = null;
    state.macroRec.currentDown = false;
    if (!opts || !opts.silent) renderActionBody();
  }
  function startMacroRecording() {
    const p = activeProfile(); if (!p) return;
    const src = state.selectedSource;
    const a = getBinding(p, src);
    if (!a || a.type !== 'macro') return;
    if (state.keyCapture) stopCapture();
    stopMacroRecording({ silent: true });
    // "Записать заново" starts a clean recording: the old steps are replaced
    // instead of silently appending to them (manual add/reorder stays below).
    if ((a.steps || []).length) {
      const fresh = clone(a);
      fresh.steps = [];
      setBinding(src, fresh);
      refreshBindingDisplays();
      scheduleSave();
    }
    state.captureError = '';
    state.macroRec = { active: true, source: src, keyDownAt: 0, lastKeyUpAt: 0, currentVk: 0, currentDown: false };
    window.addEventListener('keydown', onMacroKeyDown, true);
    window.addEventListener('keyup', onMacroKeyUp, true);
    window.addEventListener('blur', onMacroBlur);
    renderActionBody();
    const btn = $('#inspector [data-insp="macro-stop"]');
    if (btn) { try { btn.focus(); } catch (_) { /* ignore */ } }
  }
  function onMacroBlur() { stopMacroRecording(); }
  function macroNow() { return (window.performance && performance.now) ? performance.now() : Date.now(); }
  const MACRO_MODIFIER_KEYS = ['Control', 'Shift', 'Alt', 'Meta', 'OS', 'AltGraph', 'CapsLock', 'Dead', 'Process'];
  function onMacroKeyDown(e) {
    const rec = state.macroRec;
    if (!rec || !rec.active || rec.source !== state.selectedSource) return;
    if (MACRO_MODIFIER_KEYS.indexOf(e.key) >= 0) { e.preventDefault(); e.stopPropagation(); return; }
    e.preventDefault(); e.stopPropagation();
    if (e.repeat) return;
    const now = macroNow();
    if ((e.key === 'Escape' || e.key === 'Esc') && !e.ctrlKey && !e.shiftKey && !e.altKey && !e.metaKey) {
      stopMacroRecording();
      return;
    }
    const p = activeProfile();
    const a = p ? getBinding(p, rec.source) : null;
    if (!a || a.type !== 'macro') { stopMacroRecording({ silent: true }); return; }
    if (!Array.isArray(a.steps)) a.steps = [];
    if (a.steps.length >= MAX_MACRO_STEPS) {
      stopMacroRecording({ silent: true });
      refreshBindingDisplays(); renderActionBody();
      makeToast('Лимит ' + MAX_MACRO_STEPS + ' шагов — запись остановлена', 'info', 3200);
      return;
    }
    const vk = keyToVk(e);
    if (!vk) {
      state.captureError = 'Эта клавиша не поддерживается. Используйте буквы, цифры, F1–F12, стрелки, Enter, Esc, Tab, Space, Backspace, Delete, Home, End, PageUp, PageDown или Insert.';
      renderActionBody();
      return;
    }
    const mods = [];
    if (e.ctrlKey) mods.push('ctrl');
    if (e.shiftKey) mods.push('shift');
    if (e.altKey) mods.push('alt');
    if (e.metaKey) mods.push('win');
    // Pause between the previous key-up and this key-down belongs to the
    // previous step (the engine waits pause_ms after a step).
    if (a.steps.length && rec.lastKeyUpAt > 0) {
      const gap = now - rec.lastKeyUpAt;
      if (gap >= 50) {
        const rounded = Math.min(MACRO_PAUSE_MAX, Math.max(0, Math.round(gap / 10) * 10));
        a.steps[a.steps.length - 1].pause_ms = rounded;
      }
    }
    a.steps.push({ vk: vk, mods: mods, hold_ms: 0, pause_ms: 0 });
    rec.keyDownAt = now; rec.currentVk = vk; rec.currentDown = true; rec.lastKeyUpAt = 0;
    state.captureError = '';
    if (a.steps.length >= MAX_MACRO_STEPS) {
      stopMacroRecording({ silent: true });
      refreshBindingDisplays(); renderActionBody(); scheduleSave();
      makeToast('Лимит ' + MAX_MACRO_STEPS + ' шагов — запись остановлена', 'info', 3200);
      return;
    }
    renderActionBody(); refreshBindingDisplays(); scheduleSave();
  }
  function onMacroKeyUp(e) {
    const rec = state.macroRec;
    if (!rec || !rec.active || !rec.currentDown) return;
    if (MACRO_MODIFIER_KEYS.indexOf(e.key) >= 0) return;
    const vk = keyToVk(e);
    if (vk !== rec.currentVk) return;
    e.preventDefault(); e.stopPropagation();
    rec.currentDown = false;
    const now = macroNow();
    const p = activeProfile();
    const a = p ? getBinding(p, rec.source) : null;
    if (a && a.type === 'macro' && Array.isArray(a.steps) && a.steps.length) {
      const hold = now - rec.keyDownAt;
      if (hold >= 120) a.steps[a.steps.length - 1].hold_ms = Math.min(MACRO_HOLD_MAX, Math.max(0, Math.round(hold / 10) * 10));
    }
    rec.lastKeyUpAt = now;
    renderActionBody(); refreshBindingDisplays(); scheduleSave();
  }

  function mouseBodyHtml(action) {
    const b = action.button || 'left';
    const m = action.mode || 'hold';
    const opt = function (v, l, cur) { return '<option value="' + v + '"' + (v === cur ? ' selected' : '') + '>' + l + '</option>'; };
    return '<div class="insp-grid2">' +
      '<label class="mini-field"><span>Кнопка</span><select class="select select-sm" data-insp="mouse-button">' + opt('left', 'Левая (ЛКМ)', b) + opt('right', 'Правая (ПКМ)', b) + opt('middle', 'Средняя (СКМ)', b) + '</select></label>' +
      '<label class="mini-field"><span>Режим</span><select class="select select-sm" data-insp="mouse-mode">' + opt('hold', 'Удержание', m) + opt('tap', 'Одиночный клик', m) + '</select></label>' +
      '</div><p class="hint">«Удержание» удобно для выделения и перетаскивания: кнопка мыши остаётся зажатой, пока зажата кнопка геймпада. «Одиночное нажатие» — короткий клик.</p>';
  }

  function launchBodyHtml(src, action) {
    const actual = presetOf(action);
    const inDraft = state.launchDraftSrc === src;
    const preset = inDraft ? 'custom' : actual;
    let value = '';
    if (preset === 'custom') value = actual === 'custom' ? (action.target || '') : (state.launchCustom[src] || '');
    const opt = function (v, l, cur) { return '<option value="' + v + '"' + (v === cur ? ' selected' : '') + '>' + l + '</option>'; };
    return '<label class="mini-field"><span>Что запускать</span><select class="select" data-insp="launch-preset">' +
        opt('telegram', 'Telegram', preset) + opt('steam', 'Steam', preset) + opt('custom', 'Своё…', preset) +
      '</select></label>' +
      '<div class="mini-field" data-launch-custom' + (preset === 'custom' ? '' : ' hidden') + '>' +
        '<span>Ссылка или путь</span>' +
        '<input type="text" class="input" data-insp="launch-target" value="' + escAttr(value) + '" placeholder="https://… или C:\\Путь\\app.exe" spellcheck="false" autocomplete="off">' +
        '<p class="hint">HTTPS-ссылка или полный путь к .exe. Значение применится после подтверждения (Enter или уход из поля). Пустое поле вернёт Telegram.</p>' +
      '</div>';
  }

  function systemBodyHtml(action) {
    const cur = action.name || '';
    const opts = systemList().map(function (s) {
      return '<option value="' + escAttr(s.id) + '"' + (s.id === cur ? ' selected' : '') + '>' + esc(s.label) + '</option>';
    }).join('');
    return '<label class="mini-field"><span>Системное действие</span><select class="select" data-insp="system-name">' + opts + '</select></label>' +
      '<p class="hint">Системные действия выполняются через SendInput и COM и не требуют драйверов. Win-сочетания со стрелками откладываются до отпускания стрелок.</p>';
  }

  function actionBodyInnerHtml(src, action, noProfile) {
    if (noProfile) {
      return '<div class="insp-note">Нет активного профиля: выберите профиль в шапке экрана или включите «Авто», чтобы редактировать назначения.</div>';
    }
    let type = action.type || 'disabled';
    if (!ACTION_TYPES.some(function (t) { return t[0] === type; })) type = 'disabled';
    const capturing = !!state.keyCapture;
    // Primary control: one clear recorder — "press a key or a combo of up to
    // three keys". Everything else (mouse, launch, system, macro, manual key
    // selection) is one click away in the collapsible "Другие действия".
    const quick = '<div class="insp-quick">' +
      '<button type="button" class="insp-quick-btn' + (capturing ? ' is-capturing' : '') + '" data-insp="capture" aria-pressed="' + (capturing ? 'true' : 'false') + '">' +
        '<span class="insp-quick-icon" aria-hidden="true"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><rect x="2.5" y="6" width="19" height="12" rx="2.6"/><path d="M6.5 10h.01M10 10h.01M13.5 10h.01M17 10h.01M7.5 14h9"/></svg></span>' +
        '<span class="insp-quick-copy"><b>' + (capturing ? 'Слушаю клавиатуру…' : 'Нажмите клавишу или сочетание клавиш') + '</b>' +
          '<small>' + (capturing ? 'До трёх клавиш, например Ctrl+Shift+T. <kbd>Esc</kbd> — отмена.' : 'До трёх клавиш: например Alt+Tab, Ctrl+C, Ctrl+Shift+Tab. Нажмите, чтобы записать.') + '</small></span>' +
        '<span class="insp-quick-cta">' + (capturing ? 'Слушаю…' : 'Записать') + '</span>' +
      '</button>' +
      (capturing ? '<div class="capture-box"><span class="capture-pulse" aria-hidden="true"></span><span>Нажмите клавишу или сочетание до трёх клавиш. <kbd>Esc</kbd> — отменить захват</span><button type="button" class="btn btn-ghost btn-sm" data-insp="capture-cancel">Отмена</button></div>' : '') +
      (state.captureError ? '<div class="field-error" role="alert">' + esc(state.captureError) + '</div>' : '') +
    '</div>';
    let body = '';
    if (type === 'key') body = keyManualBodyHtml(action);
    else if (type === 'macro') body = macroBodyHtml(action);
    else if (type === 'mouse') body = mouseBodyHtml(action);
    else if (type === 'launch') body = launchBodyHtml(src, action);
    else if (type === 'system') body = systemBodyHtml(action);
    else body = '<div class="insp-note">' + pmL('Зона отключена и ничего не делает. Нажмите «Записать» выше, чтобы назначить клавишу или сочетание, или выберите другой тип действия.', 'This zone is disabled and does nothing. Press “Record” above to assign a key or shortcut, or choose another action type.') + '</div>';
    const typeOpts = ACTION_TYPES.map(function (t) {
      return '<option value="' + t[0] + '"' + (t[0] === type ? ' selected' : '') + '>' + t[1] + '</option>';
    }).join('');
    const cur = describeAction(action);
    return quick +
      '<details class="insp-more" id="insp-more"' + (state.inspMoreOpen ? ' open' : '') + '>' +
        '<summary>Другие действия и ручная настройка <span class="insp-more-cur">' + esc(cur) + '</span></summary>' +
        '<div class="insp-more-body">' +
          '<label class="mini-field"><span>Тип действия</span><select class="select" data-insp="type">' + typeOpts + '</select></label>' +
          '<div class="action-body">' + body + '</div>' +
        '</div>' +
      '</details>';
  }

  function renderActionBody() {
    const host = $('#insp-action-body'); if (!host) return;
    const p = activeProfile();
    const a = getBinding(p, state.selectedSource);
    host.innerHTML = actionBodyInnerHtml(state.selectedSource, a, !p);
    updateActionBadge(a);
    updateResetBtn(a);
    syncPadSelection();
  }

  function triggerHtml(profile, src) {
    const isL = src === 'l2';
    const val = clampInt(num(profile ? (isL ? profile.l2_threshold : profile.r2_threshold) : 96, 96), 8, 250);
    return '<div class="insp-trigger">' +
      '<div class="threshold-head"><label for="insp-threshold">Порог срабатывания ' + (isL ? 'L2' : 'R2') + '</label><span class="threshold-val" data-threshold-out>' + val + ' / 250</span></div>' +
      '<input type="range" id="insp-threshold" min="8" max="250" step="1" value="' + val + '" data-insp="threshold" aria-label="Порог срабатывания триггера"' + (profile ? '' : ' disabled') + '>' +
      '<div class="threshold-scale"><span>8 — лёгкое касание</span><span>250 — до упора</span></div>' +
      '<p class="hint">Триггер считается нажатым, когда аналоговое значение достигает порога или превышает его (сравнение ≥; по умолчанию 96).</p>' +
      '</div>';
  }

  function squareChordListHtml(p) {
    return sourcesList().filter(function (s) { return s.id.indexOf('square+') === 0; }).map(function (s) {
      const a = getBinding(p, s.id);
      const dis = a.type === 'disabled';
      return '<button type="button" class="combo-link' + (dis ? ' is-empty' : '') + '" data-goto-source="' + escAttr(s.id) + '" title="' + escAttr('Открыть «' + s.label + '»: ' + describeAction(a)) + '">' +
        '<b>' + esc(s.label) + '</b><span>' + esc(shortAction(a)) + '</span></button>';
    }).join('');
  }
  function squarePartnerBlockHtml(src, p) {
    if (!p || src === 'square' || src.indexOf('square+') === 0) return '';
    if (SQUARE_PARTNERS.indexOf(src) < 0) return '';
    const chordId = 'square+' + src;
    const a = getBinding(p, chordId);
    const dis = a.type === 'disabled';
    const label = sourceLabel(chordId) || ('□ + ' + sourceLabel(src));
    return '<div class="insp-layer-block">' +
      '<div class="insp-layer-head"><span class="insp-layer-tag">С □</span><b>' + esc(label) + '</b>' +
      '<button type="button" class="btn btn-ghost btn-sm" data-goto-source="' + escAttr(chordId) + '">Настроить</button></div>' +
      '<p class="hint">' + (dis
        ? pmL('Для «' + label + '» действие не задано — при зажатом □ сработает обычное действие этой кнопки (' + shortAction(getBinding(p, src)) + ').', 'No action is assigned to “' + label + '” — while □ is held, this button’s usual action applies (' + enTr(shortAction(getBinding(p, src))) + ').')
        : pmL('При зажатом □ вместо обычного действия сработает: <b>' + esc(describeAction(a)) + '</b>', 'While □ is held, this fires instead of the usual action: <b>' + esc(describeAction(a)) + '</b>')) + '</p></div>';
  }

  function squareHelpHtml() {
    const p = activeProfile();
    const isBrowser = !!(p && p.kind === 'browser');
    const links = squareChordListHtml(p);
    const gestures = isBrowser
      ? '<div class="insp-gestures"><b>Жесты: удерживайте □ и ведите левый стик</b>' +
        '<ul>' +
          '<li><b>←</b> — назад (Alt+←)</li>' +
          '<li><b>→</b> — вперёд (Alt+→)</li>' +
          '<li><b>→ ←</b> — вернуть закрытую вкладку (Ctrl+Shift+T)</li>' +
          '<li><b>↓ →</b> — закрыть вкладку (Ctrl+W)</li>' +
          '<li><b>↓ ↑</b> — обновить (F5)</li>' +
          '<li><b>↑</b> — новая вкладка / Табло (Ctrl+T)</li>' +
        '</ul>' +
        '<small>Жест срабатывает при отпускании □; пока □ удерживается для жеста, курсор, прокрутка и кнопки-партнёры заморожены. В самой вкладке настроек жесты не выполняются.</small></div>'
      : '';
    return '<div class="insp-square-help"><b>□ — функциональная клавиша (слой команд)</b>' +
      'Удерживайте □ и нажмите любую другую кнопку: если для неё задано действие «□ + кнопка», сработает оно, иначе — обычное действие этой кнопки. Сама по себе □ ничего не нажимает (если ей не назначено действие). За одно удержание □ можно нажать несколько □-комбинаций; в браузерных профилях □ + левый стик — жесты.' +
      gestures +
      '<div class="combo-links combo-links-all">' + links + '</div></div>';
  }

  function renderInspector() {
    const host = $('#inspector-body'); if (!host) return;
    const p = activeProfile();
    const src = state.selectedSource;
    if (state._inspSrc !== src) {
      state._inspSrc = src;
      state.inspMoreOpen = false;
      state.captureError = '';
    }
    const meta = sourceMeta(src);
    const action = getBinding(p, src);
    const isTrigger = src === 'l2' || src === 'r2';
    const isSquare = src === 'square';
    const chordPartner = src.indexOf('square+') === 0 ? src.slice(7) : null;
    const profLine = p
      ? 'Профиль: <b>' + esc(p.name || p.id) + '</b>'
      : 'Нет активного профиля';
    host.innerHTML =
      '<div class="insp-head">' +
        '<div><div class="eyebrow">Инспектор зоны</div>' +
        '<h2 class="insp-title">' + esc(meta.label) + '</h2>' +
        (chordPartner ? '<button type="button" class="link-btn insp-back" data-goto-source="' + escAttr(chordPartner) + '">← К кнопке ' + esc(sourceLabel(chordPartner)) + '</button>' : '') +
        '<div class="insp-sub">' + profLine + ' <code class="code-chip">' + esc(src) + '</code></div></div>' +
        '<button type="button" class="btn btn-ghost btn-sm" data-insp="reset"' + (action.type === 'disabled' || !p ? ' disabled' : '') + ' title="Сбросить кнопку (Ничего)">Сбросить</button>' +
      '</div>' +
      '<div class="insp-current"><span class="insp-current-label">Действие</span><span class="action-badge" id="insp-action-badge" data-type="' + escAttr(action.type || 'disabled') + '">' + esc(describeAction(action)) + '</span></div>' +
      '<div id="insp-action-body">' + actionBodyInnerHtml(src, action, !p) + '</div>' +
      squarePartnerBlockHtml(src, p) +
      (isTrigger ? triggerHtml(p, src) : '') +
      (isSquare ? squareHelpHtml() : '') +
      '<p class="insp-foot">Изменения применяются сразу и автоматически сохраняются в файл настроек.</p>';
    syncPadSelection();
    syncRanges(host);
  }

  /* ---------- Key capture ---------- */
  function keyToVk(e) {
    const code = e.code || '';
    if (/^Key[A-Z]$/.test(code)) return code.charCodeAt(3);
    if (/^Digit[0-9]$/.test(code)) return code.charCodeAt(5);
    if (/^Numpad[0-9]$/.test(code)) return code.charCodeAt(6);
    if (/^F([1-9]|1[0-2])$/.test(code)) return 111 + Number(code.slice(1));
    const named = {
      Enter: 13, NumpadEnter: 13, Escape: 27, Esc: 27, Tab: 9, ' ': 32, Spacebar: 32, Backspace: 8, Delete: 46,
      ArrowLeft: 37, ArrowUp: 38, ArrowRight: 39, ArrowDown: 40, Home: 36, End: 35, PageUp: 33, PageDown: 34, Insert: 45,
    };
    if (Object.prototype.hasOwnProperty.call(named, e.key)) return named[e.key];
    return 0;
  }
  function startCapture() {
    if (state.keyCapture || !activeProfile()) return;
    if (state.macroRec && state.macroRec.active) stopMacroRecording({ silent: true });
    state.keyCapture = true;
    state.captureError = '';
    window.addEventListener('keydown', onCaptureKey, true);
    document.addEventListener('pointerdown', onCapturePointer, true);
    window.addEventListener('blur', onCaptureWindowBlur);
    renderActionBody();
    const btn = $('#inspector [data-insp="capture-cancel"]') || $('#inspector [data-insp="capture"]');
    if (btn) { try { btn.focus(); } catch (_) {} }
  }
  function stopCapture() {
    state.keyCapture = false;
    window.removeEventListener('keydown', onCaptureKey, true);
    document.removeEventListener('pointerdown', onCapturePointer, true);
    window.removeEventListener('blur', onCaptureWindowBlur);
  }
  function cancelCapture() {
    if (!state.keyCapture) return;
    stopCapture();
    state.captureError = '';
    renderActionBody();
  }
  function onCapturePointer(e) {
    if (!state.keyCapture) return;
    const t = e.target && e.target.closest ? e.target.closest('[data-insp="capture"], [data-insp="capture-cancel"]') : null;
    if (!t) cancelCapture();
  }
  function onCaptureWindowBlur() {
    if (state.keyCapture) cancelCapture();
  }
  function onCaptureKey(e) {
    if (!state.keyCapture) return;
    e.preventDefault();
    e.stopPropagation();
    if (e.repeat) return;
    const k = e.key;
    if (k === 'Control' || k === 'Shift' || k === 'Alt' || k === 'Meta' || k === 'OS' || k === 'AltGraph' || k === 'CapsLock' || k === 'Dead' || k === 'Process') return;
    if (!e.ctrlKey && !e.shiftKey && !e.altKey && !e.metaKey && (k === 'Escape' || k === 'Esc')) { cancelCapture(); return; }
    if (!k || k === 'Unidentified' || e.keyCode === 0) {
      state.captureError = 'Пустое нажатие не записано. Нажмите обычную клавишу или сочетание.';
      renderActionBody();
      const btn = $('#inspector [data-insp="capture-cancel"]'); if (btn) { try { btn.focus(); } catch (_) {} }
      return;
    }
    const vk = keyToVk(e);
    if (!vk) {
      state.captureError = 'Эта клавиша не поддерживается. Используйте буквы, цифры, F1–F12, стрелки, Enter, Esc, Tab, Space, Backspace, Delete, Home, End, PageUp, PageDown, Insert — или выберите вручную в «Другие действия».';
      renderActionBody();
      const btn = $('#inspector [data-insp="capture-cancel"]'); if (btn) { try { btn.focus(); } catch (_) {} }
      return;
    }
    const mods = [];
    if (e.ctrlKey) mods.push('ctrl');
    if (e.shiftKey) mods.push('shift');
    if (e.altKey) mods.push('alt');
    if (e.metaKey) mods.push('win');
    // At most three keys in total: up to two modifiers + one main key.
    if (mods.length + 1 > 3) {
      state.captureError = 'До трёх клавиш в сочетании: например Ctrl+Shift+T или Alt+Tab. Отпустите лишний модификатор и нажмите снова.';
      renderActionBody();
      const cancelBtn = $('#inspector [data-insp="capture-cancel"]'); if (cancelBtn) { try { cancelBtn.focus(); } catch (_) {} }
      return;
    }
    const p = activeProfile(); if (!p) { cancelCapture(); return; }
    const cur = getBinding(p, state.selectedSource);
    const next = { type: 'key', vk: vk, mods: mods, repeat: !!cur.repeat };
    stopCapture();
    state.captureError = '';
    setBinding(state.selectedSource, next);
    renderActionBody();
    refreshBindingDisplays();
    scheduleSave();
  }

  /* ---------- Inspector event handlers ---------- */
  function mutateKeyAction(patch) {
    const p = activeProfile(); if (!p) return null;
    const cur = clone(getBinding(p, state.selectedSource));
    const base = cur.type === 'key' ? cur : { type: 'key', vk: 67, mods: ['ctrl'], repeat: false };
    const next = Object.assign({}, base, patch, { type: 'key' });
    setBinding(state.selectedSource, next);
    refreshBindingDisplays();
    scheduleSave();
    return next;
  }
  function changeActionType(type) {
    const p = activeProfile(); if (!p) return;
    if (state.keyCapture) stopCapture();
    if (state.macroRec && state.macroRec.active) stopMacroRecording({ silent: true });
    const src = state.selectedSource;
    state.launchDraftSrc = null;
    let a;
    if (type === 'key') a = { type: 'key', vk: 67, mods: ['ctrl'], repeat: false };
    else if (type === 'macro') a = { type: 'macro', steps: [], repeat: false, cancel_on_release: false };
    else if (type === 'mouse') a = { type: 'mouse', button: 'left', mode: 'hold' };
    else if (type === 'launch') a = { type: 'launch', target: 'telegram' };
    else if (type === 'system') a = { type: 'system', name: (systemList()[0] && systemList()[0].id) || 'minimize_all' };
    else a = { type: 'disabled' };
    setBinding(src, a);
    renderActionBody();
    refreshBindingDisplays();
    scheduleSave();
  }
  function resetBinding() {
    const p = activeProfile(); if (!p) return;
    if (state.keyCapture) stopCapture();
    if (state.macroRec && state.macroRec.active) stopMacroRecording({ silent: true });
    state.captureError = '';
    state.launchDraftSrc = null;
    setBinding(state.selectedSource, { type: 'disabled' });
    renderInspector();
    refreshBindingDisplays();
    scheduleSave();
  }

  function onInspectorClick(e) {
    if (e.target.closest && e.target.closest('.insp-more > summary')) {
      // The details element toggles itself right after this click; remember
      // the new state so re-renders (capture, type change) keep it open.
      state.inspMoreOpen = !state.inspMoreOpen;
    }
    const btn = e.target.closest('[data-insp], [data-goto-source]');
    if (!btn) return;
    if (btn.dataset.gotoSource) { selectSource(btn.dataset.gotoSource, { scroll: false }); return; }
    const act = btn.dataset.insp;
    if (act === 'capture') { if (state.keyCapture) cancelCapture(); else startCapture(); }
    else if (act === 'capture-cancel') cancelCapture();
    else if (act === 'reset') resetBinding();
    else if (act === 'macro-record') startMacroRecording();
    else if (act === 'macro-stop') stopMacroRecording();
    else if (act === 'macro-clear' || act === 'macro-del' || act === 'macro-add' || act === 'macro-up' || act === 'macro-down') {
      const p = activeProfile(); if (!p) return;
      const a = clone(getBinding(p, state.selectedSource));
      if (a.type !== 'macro') return;
      if (state.macroRec && state.macroRec.active) stopMacroRecording({ silent: true });
      const steps = Array.isArray(a.steps) ? a.steps.slice() : [];
      if (act === 'macro-clear') { a.steps = []; state.captureError = ''; }
      else if (act === 'macro-del') {
        const idx = Number(btn.dataset.idx);
        if (Number.isInteger(idx) && idx >= 0 && idx < steps.length) steps.splice(idx, 1);
        a.steps = steps; state.captureError = '';
      } else if (act === 'macro-up' || act === 'macro-down') {
        const idx = Number(btn.dataset.idx);
        const swap = act === 'macro-up' ? idx - 1 : idx + 1;
        if (Number.isInteger(idx) && Number.isInteger(swap) && idx >= 0 && idx < steps.length && swap >= 0 && swap < steps.length) {
          const tmp = steps[idx]; steps[idx] = steps[swap]; steps[swap] = tmp;
        }
        a.steps = steps; state.captureError = '';
      } else {
        const sel = $('#inspector [data-insp="macro-add-key"]');
        const vk = sel ? parseInt(sel.value, 10) : 0;
        if (!vk) { state.captureError = 'Выберите клавишу для нового шага.'; renderActionBody(); return; }
        if (steps.length >= MAX_MACRO_STEPS) { state.captureError = 'Лимит ' + MAX_MACRO_STEPS + ' шагов достигнут.'; renderActionBody(); return; }
        const mods = [];
        ['ctrl', 'shift', 'alt', 'win'].forEach(function (m) {
          const cb = $('#inspector [data-insp-add-mod="' + m + '"]');
          if (cb && cb.checked) mods.push(m);
        });
        steps.push({ vk: vk, mods: mods, hold_ms: 0, pause_ms: 0 });
        a.steps = steps; state.captureError = '';
      }
      setMacroSteps(a, a.steps);
      setBinding(state.selectedSource, a);
      renderActionBody(); refreshBindingDisplays(); scheduleSave();
    }
  }

  function onInspectorInput(e) {
    const el = e.target;
    if (el.matches && el.matches('[data-insp="threshold"]')) {
      const p = activeProfile(); if (!p) return;
      const v = clampInt(el.value, 8, 250);
      if (state.selectedSource === 'l2') p.l2_threshold = v; else if (state.selectedSource === 'r2') p.r2_threshold = v; else return;
      const out = $('#inspector [data-threshold-out]');
      if (out) out.textContent = v + ' / 250';
      el.style.setProperty('--fill', (((v - 8) / 242) * 100).toFixed(1) + '%');
      updateLiveDom();
      scheduleSave();
    }
  }

  function onInspectorChange(e) {
    const el = e.target;
    if (!el || !el.matches) return;
    const p = activeProfile(); if (!p) return;
    if (el.matches('[data-insp="type"]')) { changeActionType(el.value); return; }
    if (el.matches('[data-insp="macro-repeat"], [data-insp="macro-cancel"], [data-insp="macro-hold"], [data-insp="macro-pause"]')) {
      const a = clone(getBinding(p, state.selectedSource));
      if (a.type !== 'macro') return;
      const steps = Array.isArray(a.steps) ? a.steps.map(function (s) { return Object.assign({}, s); }) : [];
      if (el.matches('[data-insp="macro-repeat"]')) a.repeat = !!el.checked;
      else if (el.matches('[data-insp="macro-cancel"]')) a.cancel_on_release = !!el.checked;
      else {
        const idx = Number(el.dataset.idx);
        if (!Number.isInteger(idx) || idx < 0 || idx >= steps.length) return;
        if (el.matches('[data-insp="macro-hold"]')) {
          const v = clampInt(el.value, 0, MACRO_HOLD_MAX);
          steps[idx].hold_ms = v; el.value = String(v);
        } else {
          const v = clampInt(el.value, 0, MACRO_PAUSE_MAX);
          steps[idx].pause_ms = v; el.value = String(v);
        }
      }
      setMacroSteps(a, steps);
      setBinding(state.selectedSource, a);
      refreshBindingDisplays();
      scheduleSave();
      return;
    }
    if (el.matches('[data-insp="key-select"]')) {
      const vk = parseInt(el.value, 10);
      if (!vk) return;
      mutateKeyAction({ vk: vk });
      const ro = $('#inspector [data-key-readout]'); if (ro) ro.textContent = keyName(vk);
      const rv = $('#inspector [data-key-vk]'); if (rv) rv.textContent = String(vk);
      return;
    }
    if (el.matches('[data-insp-mod]')) {
      const mods = [];
      ['ctrl', 'shift', 'alt', 'win'].forEach(function (m) {
        const cb = $('#inspector [data-insp-mod="' + m + '"]');
        if (cb && cb.checked) mods.push(m);
      });
      mutateKeyAction({ mods: mods });
      return;
    }
    if (el.matches('[data-insp="repeat"]')) { mutateKeyAction({ repeat: !!el.checked }); return; }
    if (el.matches('[data-insp="mouse-button"]')) {
      const cur = getBinding(p, state.selectedSource);
      const next = { type: 'mouse', button: el.value, mode: cur.type === 'mouse' ? (cur.mode || 'hold') : 'hold' };
      setBinding(state.selectedSource, next); refreshBindingDisplays(); scheduleSave();
      return;
    }
    if (el.matches('[data-insp="mouse-mode"]')) {
      const cur = getBinding(p, state.selectedSource);
      const next = { type: 'mouse', button: cur.type === 'mouse' ? (cur.button || 'left') : 'left', mode: el.value };
      setBinding(state.selectedSource, next); refreshBindingDisplays(); scheduleSave();
      return;
    }
    if (el.matches('[data-insp="system-name"]')) {
      setBinding(state.selectedSource, { type: 'system', name: el.value });
      refreshBindingDisplays(); scheduleSave();
      return;
    }
    if (el.matches('[data-insp="launch-preset"]')) {
      const src = state.selectedSource;
      const cur = getBinding(p, src);
      const val = el.value;
      if (val === 'custom') {
        const remembered = state.launchCustom[src] || '';
        if (remembered) {
          state.launchDraftSrc = null;
          setBinding(src, { type: 'launch', target: remembered });
          renderActionBody(); refreshBindingDisplays(); scheduleSave();
        } else {
          state.launchDraftSrc = src;
          renderActionBody();
          const inp = $('#inspector [data-insp="launch-target"]');
          if (inp) { try { inp.focus(); } catch (_) {} }
        }
        return;
      }
      if (cur.type === 'launch' && cur.target === val) return;
      state.launchDraftSrc = null;
      setBinding(src, { type: 'launch', target: val });
      renderActionBody(); refreshBindingDisplays(); scheduleSave();
      return;
    }
    if (el.matches('[data-insp="launch-target"]')) {
      const src = state.selectedSource;
      const v = String(el.value || '').trim();
      if (!v) {
        state.launchDraftSrc = null;
        setBinding(src, { type: 'launch', target: 'telegram' });
        renderActionBody(); refreshBindingDisplays(); scheduleSave();
        return;
      }
      state.launchCustom[src] = v;
      state.launchDraftSrc = null;
      setBinding(src, { type: 'launch', target: v });
      el.value = v;
      renderActionBody(); refreshBindingDisplays(); scheduleSave();
      return;
    }
  }

  function onInspectorFocusOut(e) {
    if (!state.inspectorPending || state.keyCapture) return;
    const insp = $('#inspector');
    const to = e.relatedTarget;
    if (insp && to && insp.contains(to)) return;
    if (insp && document.activeElement && insp.contains(document.activeElement) && document.activeElement !== document.body) return;
    state.inspectorPending = false;
    renderInspector();
  }

  /* ====================================================================== *
   *  PROFILES SCREEN
   * ====================================================================== */
  function updateProfileSelectors() {
    state._gpSelSig = '';
    updateGamepadHeader();
    if (state.display && state.config) {
      const act = profileById(state.display.active_profile);
      if (act) state.display.active_profile_name = act.name;
    }
    updateRecContext();
    updateHeader();
    if (state.screen !== 'profiles') updateInspectorIfSafe();
    renderPadTags();
    renderPadExtra();
    renderRecMini();
  }

  function renderProfiles() {
    if (!state.config) return;
    ensureSelectedProfile();
    const search = $('#prof-search');
    if (search && search.value !== state.profileSearch) search.value = state.profileSearch;
    const newBtn = $('#btn-new-profile');
    if (newBtn) {
      const full = profiles().length >= MAX_PROFILES;
      newBtn.disabled = full;
      newBtn.title = full ? ('Достигнут лимит ' + MAX_PROFILES + ' профилей') : 'Создать новый профиль';
    }
    renderProfilesList();
    renderProfileEditor();
  }

  function renderProfilesList() {
    const host = $('#prof-list'); if (!host) return;
    const list = profiles();
    const q = String(state.profileSearch || '').trim().toLowerCase();
    const d = state.display || {};
    const activeId = d.active_profile;
    const filtered = list.filter(function (p) {
      if (!q) return true;
      const hay = [p.name, p.id].concat(Array.isArray(p.rules) ? p.rules : []);
      return hay.some(function (v) { return String(v == null ? '' : v).toLowerCase().indexOf(q) >= 0; });
    });
    setText($('#prof-count'), q
      ? ('Найдено ' + filtered.length + ' из ' + list.length + ' · лимит ' + MAX_PROFILES)
      : (list.length + ' из ' + MAX_PROFILES + ' ' + plural(MAX_PROFILES, ['профиля', 'профилей', 'профилей'])));
    if (!filtered.length) {
      host.innerHTML = '<div class="empty-state">' + (list.length ? 'Ничего не найдено. Измените запрос или создайте новый профиль.' : 'Профилей пока нет — нажмите «Создать».') + '</div>';
    } else {
      host.innerHTML = filtered.map(function (p) {
        const on = p.id === state.selectedProfileId;
        const kind = p.kind || 'normal';
        const rules = Array.isArray(p.rules) ? p.rules : [];
        let sub;
        if (rules.length) {
          const head = rules.slice(0, 2).join(', ') + (rules.length > 2 ? '…' : '');
          sub = rules.length + ' ' + plural(rules.length, ['правило', 'правила', 'правил']) + ' · ' + head;
        } else {
          sub = 'Без правил автопереключения';
        }
        const badges = [];
        if (p.id === activeId) {
          badges.push('<span class="prof-badge prof-badge-active">активный</span>');
          if (d.manual) badges.push('<span class="prof-badge prof-badge-pin">вручную</span>');
        }
        if (p.enabled === false) badges.push('<span class="prof-badge prof-badge-off">выкл</span>');
        return '<button type="button" class="prof-row' + (on ? ' is-selected' : '') + '" role="option" aria-selected="' + (on ? 'true' : 'false') + '" data-profile-id="' + escAttr(p.id) + '">' +
          '<span class="prof-dot' + (p.enabled === false ? ' is-off' : '') + '" data-kind="' + escAttr(kind) + '" aria-hidden="true"></span>' +
          '<span class="prof-row-main"><span class="prof-row-name">' + esc(p.name || p.id) + '</span><span class="prof-row-sub">' + esc(sub) + '</span></span>' +
          '<span class="prof-badges">' + badges.join('') + '</span></button>';
      }).join('');
    }
    state._profActiveSig = (activeId || '') + '|' + (d.manual ? '1' : '0');
  }

  function activeButtonHtml(p) {
    const d = state.display || {};
    const dis = state.profileBusy ? ' disabled' : '';
    if (d.active_profile === p.id && d.manual) {
      return '<button type="button" class="btn btn-sm" disabled>' + ICON.check + 'Активен вручную</button>';
    }
    if (d.active_profile === p.id) {
      return '<button type="button" class="btn btn-soft btn-sm" data-pe="activate" data-id="' + escAttr(p.id) + '"' + dis + ' title="Закрепить этот профиль вручную, чтобы автовыбор не переключал его">Закрепить вручную</button>';
    }
    return '<button type="button" class="btn btn-primary btn-sm" data-pe="activate" data-id="' + escAttr(p.id) + '"' + dis + '>Сделать активным</button>';
  }

  function updateProfileEditorActiveSlot() {
    const slot = $('#pe-active-slot'); if (!slot) return;
    const p = profileById(state.selectedProfileId); if (!p) return;
    slot.innerHTML = activeButtonHtml(p);
  }

  function renderProfileEditor() {
    const host = $('#profile-editor'); if (!host) return;
    const p = profileById(state.selectedProfileId);
    if (!p) {
      host.innerHTML = '<div class="empty-state">' + (profiles().length ? 'Выберите профиль в списке слева, чтобы отредактировать его.' : 'Профилей пока нет. Нажмите «Создать», чтобы добавить первый.') + '</div>';
      return;
    }
    const d = state.display || {};
    const isActive = d.active_profile === p.id;
    const kind = (p.kind === 'browser' || p.kind === 'game') ? p.kind : 'normal';
    const sc = Object.assign({ mode: 'horizontal', h_speed: 12, v_speed: 9, deadzone: 0.15, curve: 1.6, invert_h: false, smooth: false, h_mode: 'native' }, p.scroll || {});
    const rules = Array.isArray(p.rules) ? p.rules : [];
    const canDelete = profiles().length > 1;
    const atLimit = profiles().length >= MAX_PROFILES;
    const srcList = sourcesList();
    const confirming = state.confirmDeleteId === p.id;
    // Optional per-profile gyro overrides. When enabled, the profile stores a
    // full copy of the effective gyro settings and may change any of them;
    // when disabled, it inherits the global gyro card unchanged.
    const pgOn = !!(p.gyro && typeof p.gyro === 'object');
    const pgEff = Object.assign({}, gyroState(), pgOn ? p.gyro : {});
    const pgRange = function (key, label, min, max, step, digits, unit) {
      const v = clamp(num(pgEff[key], min), min, max);
      return '<label class="mini-field"><span class="field-label-line"><span>' + label + '</span><output class="field-output" data-pg-out="' + key + '">' + fmtNum(v, digits) + (unit ? ' ' + unit : '') + '</output></span>' +
        '<input type="range" min="' + min + '" max="' + max + '" step="' + step + '" value="' + v + '" data-pg-range="' + key + '"></label>';
    };
    const pgSec =
      '<div class="pe-section pe-panel" data-pe-panel="gyro"' + (state.peTab === 'gyro' ? '' : ' hidden') + '>' +
        '<h3 class="pe-section-title">Гироскоп профиля</h3>' +
        '<p class="pe-section-desc">По умолчанию профиль использует глобальные настройки из карточки «Гироскоп». Включите переопределение, чтобы задать свою чувствительность, активацию или сглаживание только для этого профиля (например, отдельно для шутера и рабочего стола).</p>' +
        '<label class="switch-row"><span class="switch"><input type="checkbox" data-prof-gyro-override' + (pgOn ? ' checked' : '') + '><span class="switch-track"></span></span>' +
          '<span class="switch-copy"><b>Переопределять гироскоп для этого профиля</b><small>Без переопределения изменения глобальной карточки сразу действуют на этот профиль.</small></span></label>' +
        (pgOn
          ? '<div class="form-grid">' +
              '<label class="mini-field"><span>Гироскоп в профиле</span><div class="switch-row"><span class="switch switch-sm"><input type="checkbox" data-pg-toggle="gyro_enabled"' + (pgEff.gyro_enabled ? ' checked' : '') + '><span class="switch-track"></span></span><span class="switch-copy"><small>Включить прицеливание гироскопом в этом профиле.</small></span></div></label>' +
              '<label class="mini-field"><span>Активация гироскопа</span><select class="select" data-pg-select="gyro_activation">' + gyroActivationOpts(pgEff.gyro_activation) + '</select></label>' +
              pgRange('gyro_sensitivity', 'Чувствительность', 1, 200, 0.5, 1, 'px/°') +
              pgRange('gyro_deadzone', 'Мёртвая зона', 0, 10, 0.05, 2, '°/с') +
              pgRange('gyro_smoothing_ms', 'Сглаживание (медленно)', 0, 250, 5, 0, 'мс') +
              pgRange('gyro_smooth_threshold', 'Порог сглаживания', 0, 100, 1, 0, '°/с') +
              pgRange('gyro_accel_strength', 'Динамическое ускорение', 0, 6, 0.05, 2, '×') +
              pgRange('gyro_accel_max', 'Максимум ускорения', 1, 8, 0.1, 1, '×') +
              pgRange('gyro_accel_ref', 'Опора ускорения', 10, 600, 5, 0, '°/с') +
              pgRange('gyro_accel_exp', 'Кривая ускорения', 0.3, 3.0, 0.05, 2, '') +
            '</div>' +
            '<div class="pe-toggle-grid">' +
              '<label class="switch-row"><span class="switch switch-sm"><input type="checkbox" data-pg-invert="x"' + (pgEff.gyro_invert_x ? ' checked' : '') + '><span class="switch-track"></span></span>' +
                '<span class="switch-copy"><b>Инвертировать горизонталь</b><small>Зеркалит поворот устройства влево/вправо для этого профиля.</small></span></label>' +
              '<label class="switch-row"><span class="switch switch-sm"><input type="checkbox" data-pg-invert="y"' + (pgEff.gyro_invert_y ? ' checked' : '') + '><span class="switch-track"></span></span>' +
                '<span class="switch-copy"><b>Инвертировать вертикаль</b><small>Зеркалит наклон устройства вверх/вниз для этого профиля.</small></span></label>' +
            '</div>'
          : '<p class="hint">Действуют общие настройки гироскопа: ' + (pgEff.gyro_enabled ? 'включён' : 'выключен') + ', активация «' + esc(gyroActivationInfo(pgEff.gyro_activation).label) + '», чувствительность ' + fmtNum(num(pgEff.gyro_sensitivity, 12), 1) + ' px/°.</p>') +
      '</div>';

    const kindSeg = [['normal', 'Обычный'], ['browser', 'Браузер'], ['game', 'Игра (handoff)']].map(function (k) {
      const on = kind === k[0];
      return '<button type="button" class="seg-btn' + (on ? ' is-active' : '') + '" data-set-kind="' + k[0] + '" aria-pressed="' + (on ? 'true' : 'false') + '">' + k[1] + '</button>';
    }).join('');
    const modeSeg = [['horizontal', 'Горизонтальная'], ['vertical', 'Вертикальная'], ['both', 'Обе оси']].map(function (k) {
      const on = sc.mode === k[0];
      return '<button type="button" class="seg-btn' + (on ? ' is-active' : '') + '" data-scroll-mode-set="' + k[0] + '" aria-pressed="' + (on ? 'true' : 'false') + '">' + k[1] + '</button>';
    }).join('');
    const hMode = (sc.h_mode === 'ctrl_wheel' || sc.h_mode === 'shift_wheel') ? sc.h_mode : 'native';
    const hModeOpts = [['native', 'Системная (HWHEEL)'], ['ctrl_wheel', 'Ctrl + колесо ↑↓'], ['shift_wheel', 'Shift + колесо ↑↓']].map(function (o) {
      return '<option value="' + o[0] + '"' + (hMode === o[0] ? ' selected' : '') + '>' + o[1] + '</option>';
    }).join('');
    const rangeField = function (key, label, min, max, step, digits, unit) {
      const v = clamp(num(sc[key], min), min, max);
      return '<label class="mini-field"><span class="field-label-line"><span>' + label + '</span><output class="field-output" data-out="' + key + '">' + fmtNum(v, digits) + (unit ? ' ' + unit : '') + '</output></span>' +
        '<input type="range" min="' + min + '" max="' + max + '" step="' + step + '" value="' + v + '" data-scroll-range="' + key + '"></label>';
    };
    const bindRows = srcList.map(function (s) {
      const a = getBinding(p, s.id);
      const dis = a.type === 'disabled';
      return '<div class="bind-row"><div class="bind-info"><span class="bind-name">' + esc(s.label) + '</span><span class="bind-act' + (dis ? ' is-empty' : '') + '" title="' + escAttr(describeAction(a)) + '">' + esc(describeAction(a)) + '</span></div>' +
        '<button type="button" class="btn btn-soft btn-sm" data-edit-binding="' + escAttr(s.id) + '">Изменить</button></div>';
    }).join('');

    const peTabsDefs = [['main', 'Основное'], ['scroll', 'Прокрутка'], ['gyro', 'Гироскоп'], ['bindings', 'Кнопки']];
    const peTab = peTabsDefs.some(function (t) { return t[0] === state.peTab; }) ? state.peTab : 'main';
    state.peTab = peTab;
    const peTabsHtml = '<div class="screen-subnav pe-tabs" role="tablist" aria-label="Разделы профиля">' +
      peTabsDefs.map(function (t) {
        const on = peTab === t[0];
        return '<button type="button" class="pe-tab' + (on ? ' is-active' : '') + '" data-pe-tab="' + t[0] + '" role="tab" aria-selected="' + (on ? 'true' : 'false') + '">' + t[1] + '</button>';
      }).join('') + '</div>';

    host.innerHTML =
      '<div class="pe-head">' +
        '<div class="pe-head-main"><div class="eyebrow">Редактор профиля</div>' +
          '<h2 class="pe-title" data-pe-title>' + esc(p.name || p.id) + '</h2>' +
          '<div class="pe-sub"><code class="code-chip">' + esc(p.id) + '</code>' +
            '<span class="pe-kind-tag" data-kind="' + escAttr(kind) + '">' + esc(KIND_LABELS[kind]) + '</span>' +
            (isActive ? '<span class="prof-badge prof-badge-active">активный</span>' : '') +
          '</div>' +
        '</div>' +
        '<div class="pe-actions">' +
          '<span id="pe-active-slot">' + activeButtonHtml(p) + '</span>' +
          '<button type="button" class="btn btn-soft btn-sm" data-pe="duplicate"' + (atLimit ? ' disabled' : '') + ' title="' + (atLimit ? ('Достигнут лимит ' + MAX_PROFILES + ' профилей') : 'Дублировать профиль') + '">' + ICON.copy + 'Дублировать</button>' +
          '<button type="button" class="btn btn-danger-soft btn-sm" data-pe="delete"' + (canDelete ? '' : ' disabled') + ' title="' + (canDelete ? 'Удалить профиль' : 'Нельзя удалить единственный профиль') + '">Удалить</button>' +
        '</div>' +
      '</div>' +
      (confirming
        ? '<div class="confirm-box" role="alertdialog" aria-label="Подтверждение удаления"><span>Удалить профиль «<b>' + esc(p.name || p.id) + '</b>»? Его назначения и правила будут потеряны.</span>' +
          '<span class="confirm-actions"><button type="button" class="btn btn-danger btn-sm" data-pe="delete-confirm">Да, удалить</button><button type="button" class="btn btn-ghost btn-sm" data-pe="delete-cancel">Отмена</button></span></div>'
        : '') +
      peTabsHtml +
      '<div class="pe-section pe-panel" data-pe-panel="main"' + (peTab === 'main' ? '' : ' hidden') + '>' +
        '<h3 class="pe-section-title">Основное</h3>' +
        '<p class="pe-section-desc">Имя, тип и правила, по которым профиль включается автоматически.</p>' +
        '<div class="form-grid">' +
          '<label class="mini-field"><span>Название</span><input type="text" class="input" data-field="name" value="' + escAttr(p.name || '') + '" maxlength="64" autocomplete="off" spellcheck="false"></label>' +
          '<div class="mini-field"><span>Тип профиля</span><div class="seg" role="group" aria-label="Тип профиля">' + kindSeg + '</div></div>' +
          '<label class="switch-row span2"><span class="switch"><input type="checkbox" data-field="enabled"' + (p.enabled !== false ? ' checked' : '') + '><span class="switch-track"></span></span>' +
            '<span class="switch-copy"><b>Профиль включён</b><small>Выключенный профиль не выбирается автоматически, но остаётся доступен для ручного закрепления.</small></span></label>' +
          '<label class="mini-field span2"><span class="field-label-line"><span>Правила автопереключения</span><span class="pe-rule-count" data-rules-count>' + rules.length + ' ' + plural(rules.length, ['правило', 'правила', 'правил']) + '</span></span>' +
            '<textarea class="textarea" data-field="rules" rows="4" spellcheck="false" placeholder="chrome.exe&#10;C:\\Program Files\\App\\app.exe&#10;Microsoft.WindowsCalculator_8wekyb3d8bbwe!App">' + esc(rules.join('\n')) + '</textarea>' +
            '<span class="hint">По одному правилу в строке: имя процесса (chrome.exe), полный путь или AUMID. Регистр не важен — правила сохраняются в нижнем регистре.</span>' +
            '<span class="hint" data-kind-hint>' + esc(KIND_HINTS[kind] || KIND_HINTS.normal) + '</span>' +
          '</label>' +
        '</div>' +
      '</div>' +
      '<div class="pe-section pe-panel" data-pe-panel="scroll"' + (peTab === 'scroll' ? '' : ' hidden') + '>' +
        '<h3 class="pe-section-title">Прокрутка стиком (не курсором)</h3>' +
        '<p class="pe-section-desc">Второй стик прокручивает содержимое окна под курсором (какой именно — зависит от «Настройки → Ввод → Стик курсора»). В режиме «Обе оси» диагональное отклонение стика прокручивает по обеим осям одновременно: вертикаль — обычное колесо, горизонталь — выбранным ниже способом.</p>' +
        '<div class="form-grid">' +
          '<div class="mini-field"><span>Режим прокрутки</span><div class="seg" role="group" aria-label="Режим прокрутки">' + modeSeg + '</div></div>' +
          '<label class="mini-field"><span>Горизонтальная прокрутка</span><select class="select" data-scroll-select="h_mode">' + hModeOpts + '</select>' +
            '<span class="hint">' + (hMode === 'ctrl_wheel'
              ? 'Ctrl + колесо: вправо = колесо вверх, влево = колесо вниз. В браузерах и Excel Ctrl+колесо обычно меняет масштаб — там лучше «Системная» или «Shift + колесо».'
              : hMode === 'shift_wheel'
                ? 'Shift + колесо: вправо = колесо вниз, влево = колесо вверх (штатная горизонтальная прокрутка браузеров и Excel).'
                : 'Системное горизонтальное колесо (WM_MOUSEHWHEEL): работает в браузерах, Проводнике, Excel; некоторые приложения его игнорируют — тогда выберите Ctrl/Shift + колесо.') + '</span></label>' +
          rangeField('h_speed', 'Горизонтальная скорость', 1, 40, 0.5, 1, 'зн/с') +
          rangeField('v_speed', 'Вертикальная скорость', 1, 40, 0.5, 1, 'зн/с') +
          rangeField('deadzone', 'Мёртвая зона', 0, 0.75, 0.01, 2, '') +
          rangeField('curve', 'Кривая отклика', 1, 4, 0.05, 2, '') +
        '</div>' +
        '<div class="pe-toggle-grid">' +
          '<label class="switch-row"><span class="switch switch-sm"><input type="checkbox" data-scroll-toggle="invert_h"' + (sc.invert_h ? ' checked' : '') + '><span class="switch-track"></span></span>' +
            '<span class="switch-copy"><b>Инвертировать горизонталь</b><small>Стик ←→ меняет направление горизонтальной прокрутки.</small></span></label>' +
          '<label class="switch-row"><span class="switch switch-sm"><input type="checkbox" data-scroll-toggle="smooth"' + (sc.smooth ? ' checked' : '') + '><span class="switch-track"></span></span>' +
            '<span class="switch-copy"><b>Плавная прокрутка</b><small>Мелкие шаги колеса вместо рывков (в Telegram лучше выключить).</small></span></label>' +
        '</div>' +
      '</div>' +
      pgSec +
      '<div class="pe-section pe-panel" data-pe-panel="bindings"' + (peTab === 'bindings' ? '' : ' hidden') + '>' +
        '<h3 class="pe-section-title">Кнопки и триггеры</h3>' +
        '<p class="pe-section-desc">Нажмите «Изменить», чтобы открыть источник в инспекторе на вкладке «Геймпад». Порог L2/R2 и комбинации с □ настраиваются там же. Источников в каталоге: ' + srcList.length + '.</p>' +
        '<div class="bind-grid">' + bindRows + '</div>' +
      '</div>';
    syncRanges(host);
  }
  function uniqueProfileId(base) {
    const ids = new Set(profiles().map(function (p) { return p.id; }));
    if (!ids.has(base)) return base;
    let i = 2;
    while (ids.has(base + '-' + i)) i++;
    return base + '-' + i;
  }
  function defaultScroll() {
    return { mode: 'horizontal', h_speed: 12, v_speed: 9, deadzone: 0.15, curve: 1.6, invert_h: false, smooth: false, h_mode: 'native' };
  }

  function newProfile() {
    if (!state.config) return;
    if (profiles().length >= MAX_PROFILES) { makeToast('Достигнут лимит ' + MAX_PROFILES + ' профилей', 'error', 3500); return; }
    const id = uniqueProfileId('profile');
    const p = {
      id: id, name: 'Новый профиль', kind: 'normal', enabled: true, rules: [], bindings: {},
      l2_threshold: 96, r2_threshold: 96, scroll: defaultScroll(),
    };
    state.config.profiles.push(p);
    state.selectedProfileId = id;
    state.confirmDeleteId = null;
    state.profileSearch = '';
    state.peTab = 'main';
    const search = $('#prof-search'); if (search) search.value = '';
    renderProfiles();
    updateProfileSelectors();
    scheduleSave();
    const nameInput = $('#profile-editor [data-field="name"]');
    if (nameInput) { try { nameInput.focus(); nameInput.select(); } catch (_) {} }
    makeToast('Профиль создан — назначьте имя, правила и кнопки', 'success', 3200);
  }

  function duplicateSelectedProfile() {
    if (!state.config) return;
    if (profiles().length >= MAX_PROFILES) { makeToast('Достигнут лимит ' + MAX_PROFILES + ' профилей', 'error', 3500); return; }
    const list = state.config.profiles;
    const idx = list.findIndex(function (p) { return p.id === state.selectedProfileId; });
    if (idx < 0) return;
    const src = list[idx];
    const copy = clone(src);
    copy.id = uniqueProfileId(String(src.id || 'profile') + '-copy');
    const baseName = String(src.name || src.id || 'Профиль');
    copy.name = (baseName + ' (копия)').slice(0, 64);
    list.splice(idx + 1, 0, copy);
    state.selectedProfileId = copy.id;
    state.confirmDeleteId = null;
    renderProfiles();
    updateProfileSelectors();
    scheduleSave();
    makeToast('Профиль дублирован: «' + copy.name + '»', 'success', 3000);
  }

  async function deleteSelectedProfile() {
    const list = profiles();
    if (list.length <= 1) return;
    const id = state.selectedProfileId;
    const idx = list.findIndex(function (p) { return p.id === id; });
    if (idx < 0) return;
    const removedName = list[idx].name || list[idx].id;
    list.splice(idx, 1);
    state.confirmDeleteId = null;
    const next = list[Math.min(idx, list.length - 1)];
    state.selectedProfileId = next ? next.id : null;
    state.editSeq++;
    state.saveError = null;
    renderProfilesList();
    renderProfileEditor();
    updateProfileSelectors();
    renderPadTags(); renderPadExtra(); updateInspectorIfSafe();
    updateSavePill();
    await flushSaveNow();
    try {
      await loadBootstrap({ refresh: true });
    } catch (err) {
      if (!err.unauthorized) makeToast('Профиль удалён, но обновить состояние не удалось: ' + err.message, 'error', 6000);
    }
    if (state.screen === 'profiles') renderProfiles();
    makeToast('Профиль «' + removedName + '» удалён', 'success', 2800);
  }

  async function activateProfile(id) {
    if (state.profileBusy || state.sessionExpired) return;
    state.profileBusy = true;
    updateGamepadHeader();
    const slot = $('#pe-active-slot'); if (slot) { const p = profileById(state.selectedProfileId); if (p) slot.innerHTML = activeButtonHtml(p); }
    try {
      await flushSaveNow();
      const targetId = id || null;
      await api('/api/profile/active', { method: 'POST', body: { id: targetId } });
      await loadBootstrap({ refresh: true });
      const p = targetId ? profileById(targetId) : null;
      makeToast(targetId ? ('Профиль «' + ((p && p.name) || targetId) + '» закреплён вручную') : 'Включён автоматический выбор профиля', 'success', 2600);
    } catch (err) {
      if (!err.unauthorized) makeToast('Не удалось сменить профиль: ' + err.message, 'error', 6000);
    }
    state.profileBusy = false;
    state._gpSelSig = '';
    updateGamepadHeader();
    const slot2 = $('#pe-active-slot'); if (slot2) { const p = profileById(state.selectedProfileId); if (p) slot2.innerHTML = activeButtonHtml(p); }
  }

  function openBindingInInspector(src) {
    if (!src) return;
    if (state.keyCapture) stopCapture();
    state.selectedSource = src;
    state.captureError = '';
    state.launchDraftSrc = null;
    state.inspectorPending = false;
    go('gamepad', { scrollInspector: true });
    selectSource(src, { scroll: false });
  }

  /* ---------- Profiles event handlers ---------- */
  function onProfileListClick(e) {
    const row = e.target.closest('[data-profile-id]');
    if (!row) return;
    const id = row.dataset.profileId;
    if (id === state.selectedProfileId) return;
    state.selectedProfileId = id;
    state.confirmDeleteId = null;
    state.editorPending = false;
    $$('#prof-list .prof-row').forEach(function (r) {
      const on = r.dataset.profileId === id;
      r.classList.toggle('is-selected', on);
      r.setAttribute('aria-selected', on ? 'true' : 'false');
    });
    renderProfileEditor();
  }

  function onProfileEditorClick(e) {
    const btn = e.target.closest('[data-pe], [data-pe-tab], [data-set-kind], [data-scroll-mode-set], [data-edit-binding]');
    if (!btn) return;
    const p = profileById(state.selectedProfileId);
    if (!p) return;
    if (btn.dataset.peTab) {
      state.peTab = btn.dataset.peTab;
      renderProfileEditor();
      const again = $('#profile-editor [data-pe-tab="' + state.peTab + '"]');
      if (again) { try { again.focus(); } catch (_) { /* ignore */ } }
      return;
    }
    if (btn.dataset.editBinding) { openBindingInInspector(btn.dataset.editBinding); return; }
    if (btn.dataset.setKind) {
      const k = btn.dataset.setKind;
      if (p.kind !== k) {
        p.kind = k;
        const hint = $('#profile-editor [data-kind-hint]');
        // re-render with new kind, keep focus on chosen kind button
        renderProfileEditor();
        renderProfilesList();
        syncDisplayUi(false);
        scheduleSave();
        const again = $('#profile-editor [data-set-kind="' + k + '"]');
        if (again) { try { again.focus(); } catch (_) {} }
        void hint;
      }
      return;
    }
    if (btn.dataset.scrollModeSet) {
      const k = btn.dataset.scrollModeSet;
      const sc = p.scroll || (p.scroll = defaultScroll());
      sc.mode = k;
      $$('#profile-editor [data-scroll-mode-set]').forEach(function (b) {
        const on = b.dataset.scrollModeSet === k;
        b.classList.toggle('is-active', on);
        b.setAttribute('aria-pressed', on ? 'true' : 'false');
      });
      scheduleSave();
      renderProfilesList();
      return;
    }
    const act = btn.dataset.pe;
    if (act === 'activate') {
      activateProfile(btn.dataset.id || state.selectedProfileId);
    } else if (act === 'duplicate') {
      duplicateSelectedProfile();
    } else if (act === 'delete') {
      if (profiles().length <= 1) return;
      state.confirmDeleteId = state.selectedProfileId;
      renderProfileEditor();
      const c = $('#profile-editor [data-pe="delete-cancel"]');
      if (c) { try { c.focus(); } catch (_) {} }
    } else if (act === 'delete-cancel') {
      state.confirmDeleteId = null;
      renderProfileEditor();
      const d = $('#profile-editor [data-pe="delete"]');
      if (d) { try { d.focus(); } catch (_) {} }
    } else if (act === 'delete-confirm') {
      deleteSelectedProfile();
    }
  }

  function onProfileEditorInput(e) {
    const el = e.target;
    const p = profileById(state.selectedProfileId);
    if (!p || !el.matches) return;
    if (el.matches('[data-field="rules"]')) {
      const n = parseRules(el.value).length;
      const out = $('#profile-editor [data-rules-count]');
      if (out) out.textContent = n + ' ' + plural(n, ['правило', 'правила', 'правил']);
      return;
    }
    if (el.matches('[data-field="name"]')) {
      const title = $('#profile-editor [data-pe-title]');
      if (title) title.textContent = el.value.trim() || 'Без названия';
      const row = $('#prof-list .prof-row[data-profile-id="' + cssEsc(p.id) + '"] .prof-row-name');
      if (row) row.textContent = el.value.trim() || 'Без названия';
      return;
    }
    if (el.matches('[data-scroll-range]')) {
      const key = el.dataset.scrollRange;
      const sc = p.scroll || (p.scroll = defaultScroll());
      const v = Number(el.value);
      if (!isFinite(v)) return;
      sc[key] = v;
      const digits = (key === 'h_speed' || key === 'v_speed') ? 1 : 2;
      const unit = (key === 'h_speed' || key === 'v_speed') ? ' зн/с' : '';
      const out = $('#profile-editor [data-out="' + key + '"]');
      if (out) out.textContent = fmtNum(v, digits) + unit;
      const min = num(el.min, 0), max = num(el.max, 100);
      el.style.setProperty('--fill', (max > min ? clamp((v - min) / (max - min) * 100, 0, 100) : 0).toFixed(1) + '%');
      scheduleSave();
      return;
    }
    if (el.matches('[data-pg-range]')) {
      if (!p.gyro || typeof p.gyro !== 'object') return;
      const key = el.dataset.pgRange;
      const v = Number(el.value);
      if (!isFinite(v) || GYRO_PROFILE_KEYS.indexOf(key) < 0) return;
      p.gyro[key] = v;
      const meta = gyroRangeMeta(key);
      const out = $('#profile-editor [data-pg-out="' + key + '"]');
      if (out) out.textContent = fmtNum(v, meta.digits) + (meta.unit ? ' ' + meta.unit : '');
      const min = num(el.min, 0), max = num(el.max, 100);
      el.style.setProperty('--fill', (max > min ? clamp((v - min) / (max - min) * 100, 0, 100) : 0).toFixed(1) + '%');
      scheduleSave();
    }
  }

  function onProfileEditorChange(e) {
    const el = e.target;
    const p = profileById(state.selectedProfileId);
    if (!p || !el.matches) return;
    if (el.matches('[data-field="name"]')) {
      let v = String(el.value || '').trim();
      if (!v) { v = p.name || 'Профиль'; el.value = v; }
      v = v.slice(0, 64);
      el.value = v;
      if (p.name !== v) {
        p.name = v;
        const title = $('#profile-editor [data-pe-title]'); if (title) title.textContent = v;
        renderProfilesList();
        updateProfileSelectors();
        scheduleSave();
      }
      return;
    }
    if (el.matches('[data-field="enabled"]')) {
      p.enabled = !!el.checked;
      renderProfilesList();
      updateProfileSelectors();
      scheduleSave();
      return;
    }
    if (el.matches('[data-field="rules"]')) {
      const parsed = parseRules(el.value);
      p.rules = parsed;
      el.value = parsed.join('\n');
      const out = $('#profile-editor [data-rules-count]');
      if (out) out.textContent = parsed.length + ' ' + plural(parsed.length, ['правило', 'правила', 'правил']);
      renderProfilesList();
      scheduleSave();
      return;
    }
    if (el.matches('[data-scroll-select]')) {
      const sc = p.scroll || (p.scroll = defaultScroll());
      const key = el.dataset.scrollSelect;
      const v = el.value;
      sc[key] = (key === 'h_mode' && (v === 'ctrl_wheel' || v === 'shift_wheel')) ? v : 'native';
      scheduleSave();
      return;
    }
    if (el.matches('[data-scroll-toggle]')) {
      const sc = p.scroll || (p.scroll = defaultScroll());
      sc[el.dataset.scrollToggle] = !!el.checked;
      scheduleSave();
      return;
    }
    if (el.matches('[data-prof-gyro-override]')) {
      if (el.checked) {
        p.gyro = profileGyroFromGlobal();
      } else {
        delete p.gyro;
      }
      renderProfileEditor();
      const again = $('#profile-editor [data-prof-gyro-override]');
      if (again) { try { again.focus(); } catch (_) {} }
      scheduleSave();
      return;
    }
    if (el.matches('[data-pg-toggle], [data-pg-select], [data-pg-invert]')) {
      if (!p.gyro || typeof p.gyro !== 'object') p.gyro = profileGyroFromGlobal();
      if (el.matches('[data-pg-toggle]')) {
        const key = el.dataset.pgToggle;
        if (GYRO_PROFILE_KEYS.indexOf(key) >= 0) p.gyro[key] = !!el.checked;
      } else if (el.matches('[data-pg-select]')) {
        const key = el.dataset.pgSelect;
        if (GYRO_PROFILE_KEYS.indexOf(key) >= 0) p.gyro[key] = el.value;
      } else {
        p.gyro[el.dataset.pgInvert === 'x' ? 'gyro_invert_x' : 'gyro_invert_y'] = !!el.checked;
      }
      scheduleSave();
    }
  }

  function onProfileEditorFocusOut(e) {
    if (!state.editorPending) return;
    const host = $('#profile-editor');
    const to = e.relatedTarget;
    if (host && to && host.contains(to)) return;
    state.editorPending = false;
    if (state.screen === 'profiles') renderProfileEditor();
  }

  function cssEsc(s) {
    s = String(s);
    if (window.CSS && CSS.escape) return CSS.escape(s);
    return s.replace(/["\\]/g, '\\$&');
  }

  /* ====================================================================== *
   *  RECOMMENDATIONS SCREEN
   * ====================================================================== */
  function renderRecList() {
    const host = $('#rec-list'); if (!host) return;
    updateRecContext();
    const recs = Array.isArray(state.recommendations) ? state.recommendations : [];
    if (!recs.length) {
      host.innerHTML = '<div class="rec-empty">' + ICON.info + '<span>Для текущего окна и профиля готовых рекомендаций нет. Ниже — общие советы «Рекомендация от нас» и матрица слотов «стрелка + свайп».</span></div>';
      return;
    }
    host.innerHTML = recs.map(function (r) {
      const changes = Array.isArray(r.changes) ? r.changes : [];
      const rows = changes.map(function (c) {
        const srcLabel = (c && (c.label || sourceLabel(c.source))) || '';
        const from = (c && c.from) || 'Ничего';
        const to = (c && c.to) || 'Ничего';
        return '<div class="rec-change"><span class="rc-source">' + esc(srcLabel) + '</span><span class="rc-from">' + esc(from) + '</span>' + ICON.arrow +
          '<span class="rc-to' + (to === 'Ничего' ? ' is-empty' : '') + '">' + esc(to) + '</span></div>';
      }).join('');
      return '<article class="card rec-card' + (r.applied ? ' is-applied' : '') + '">' +
        '<div class="rec-card-main">' +
          '<h3 class="rec-card-title">' + esc(r.title || 'Рекомендация') + (r.applied ? '<span class="prof-badge prof-badge-active">применено</span>' : '') + '</h3>' +
          (r.description ? '<p class="rec-card-desc">' + esc(r.description) + '</p>' : '') +
          (rows ? '<div class="rec-changes">' + rows + '</div>' : '') +
        '</div>' +
        '<div class="rec-card-side">' + (r.applied ? '<span class="applied-badge">' + ICON.check + 'Применено</span>' : applyButtonHtml(r, true)) + '</div>' +
      '</article>';
    }).join('');
  }

  async function applyRecommendation(id) {
    if (!id || state.recBusyId) return;
    state.recBusyId = id;
    const profBefore = (state.display && state.display.active_profile) || '';
    renderRecList();
    renderRecMini();
    if (state.screen === 'simple') updateSimpleDom();
    try {
      const resp = await api('/api/recommendations/apply', { method: 'POST', body: { id: id } });
      clearTimeout(state.saveTimer); state.saveTimer = null;
      if (resp && resp.ok === false) {
        makeToast(resp.error || 'Не удалось применить рекомендацию', 'error', 6000);
      } else {
        if (resp && resp.undo_token) state.undoRec = { token: resp.undo_token, profile: profBefore };
        if (resp.config) adoptExternalConfig(resp.config, resp.save || {});
        else if (resp.save) { state.save = mergeSave(state.save, resp.save); updateHeader(); }
        makeToast('Рекомендация применена', 'success', 3000);
        try { await loadBootstrap({ refresh: true }); }
        catch (err) { if (!err.unauthorized) { /* keep local state */ } }
      }
    } catch (err) {
      if (!err.unauthorized) makeToast('Не удалось применить рекомендацию: ' + err.message, 'error', 6500);
    }
    state.recBusyId = null;
    renderRecList();
    renderRecMini();
    if (state.screen === 'simple') updateSimpleDom();
  }

  /* ====================================================================== *
   *  OVERLAY SCREEN
   * ====================================================================== */
  function overlayCfg() {
    const raw = (state.config && state.config.overlay && typeof state.config.overlay === 'object') ? state.config.overlay : {};
    return Object.assign({}, OV_DEFAULTS, raw);
  }
  function overlayMut() {
    if (!state.config.overlay || typeof state.config.overlay !== 'object') state.config.overlay = Object.assign({}, OV_DEFAULTS);
    return state.config.overlay;
  }
  function overlayMonitorHint(ov) {
    const custom = ov.x != null;
    if (!custom) return 'Монитор: основной — столб автоматически прижат к правому краю экрана и идёт от верха до низа рабочей области.';
    return 'Позиция: X = ' + ov.x + ' px на мониторе под этой точкой; по вертикали столб всегда занимает всю высоту экрана.';
  }

  function overlayToggle(label, key, title, desc, checked) {
    return '<label class="switch-row"><span class="switch"><input type="checkbox" data-ov-toggle="' + key + '"' + (checked ? ' checked' : '') + '><span class="switch-track"></span></span>' +
      '<span class="switch-copy"><b>' + title + '</b><small>' + desc + '</small></span></label>';
  }

  function testerCfg() {
    const t = state.config && state.config.input_tester ? state.config.input_tester : {};
    return Object.assign({ visible: false, opacity: 80, x: null, y: null }, t);
  }
  function testerMut() {
    if (!state.config.input_tester || typeof state.config.input_tester !== 'object') {
      state.config.input_tester = { visible: false, opacity: 80, x: null, y: null };
    }
    return state.config.input_tester;
  }
  function testerPosText(t) {
    if (t.x == null || t.y == null) return 'Позиция: по умолчанию (левый верхний угол рабочей области).';
    return 'Позиция: X = ' + t.x + ' px, Y = ' + t.y + ' px (сохраняется после перетаскивания).';
  }

  function renderOverlayScreen() {
    const host = $('#screen-overlay'); if (!host || !state.config) return;
    const ov = overlayCfg();
    const hex = normalizeHex(ov.color);
    const tst = testerCfg();
    host.innerHTML =
      '<div class="ov-layout">' +
        '<div class="card ov-preview-card">' +
          '<div class="card-head"><div><div class="eyebrow">Живое превью</div><h2 class="card-title">Столб заряда</h2>' +
            '<p class="card-desc">Перетащите столб прямо здесь или кликните в нужное место — позиция применится сразу и сохранится. Фон имитирует тёмные и светлые обои.</p></div></div>' +
          '<div class="ov-stage is-draggable" id="ov-stage" data-theme="auto">' +
            '<span class="ov-pos-badge" id="ov-pos-badge"></span>' +
            '<span class="ov-stage-label ov-stage-label-left">тёмные обои</span>' +
            '<span class="ov-stage-label ov-stage-label-right">светлые обои</span>' +
            '<div class="ov-capsule" id="ov-capsule" role="slider" tabindex="0" aria-label="Положение столба заряда — перетащите или используйте стрелки">' +
              '<span class="ov-fill"></span>' +
              '<span class="ov-content"><svg class="ov-bolt" viewBox="0 0 10 12" fill="currentColor" aria-hidden="true"><path d="M6.2.5 1 6.8h3.2L3.6 11.5 9 5.1H5.7L6.2.5Z"/></svg><span id="ov-text"></span></span>' +
            '</div>' +
            '<span class="ov-off-note" id="ov-off-note" hidden>Оверлей скрыт</span>' +
          '</div>' +
          '<div class="ov-meta">' +
            '<div class="ov-meta-item"><span>Толщина</span><b id="ov-size">—</b></div>' +
            '<div class="ov-meta-item"><span>Высота</span><b id="ov-fmt">—</b></div>' +
            '<div class="ov-meta-item"><span>Батарея</span><b id="ov-batt">—</b></div>' +
          '</div>' +
          '<p class="hint">Столб заполняется снизу вверх, как стакан с водой: при 50% залита нижняя половина, при 100% — весь столб. Процент (1–100%) всегда показывается внутри. Толщина 10–100 px; при ≤10% включается «дыхание».</p>' +
        '</div>' +
        '<div class="ov-settings">' +
          '<div class="card">' +
            '<h2 class="ov-section-title">Форма и цвет</h2>' +
            '<div class="ov-row"><label class="ov-label" for="ov-width-range">Толщина</label>' +
              '<input type="range" id="ov-width-range" min="10" max="100" step="1" value="' + clampInt(ov.width, OV_MIN_WIDTH, 100) + '" data-ov-range="width">' +
              '<label class="ov-num"><input type="number" class="input input-num" min="10" max="100" step="1" value="' + clampInt(ov.width, OV_MIN_WIDTH, 100) + '" data-ov-num="width" aria-label="Толщина оверлея в пикселях"><span>px</span></label></div>' +
            '<div class="ov-row"><label class="ov-label" for="ov-opacity-range">Прозрачность</label>' +
              '<input type="range" id="ov-opacity-range" min="5" max="100" step="1" value="' + clampInt(ov.opacity, 5, 100) + '" data-ov-range="opacity">' +
              '<span class="ov-val" data-ov-out="opacity">' + clampInt(ov.opacity, 5, 100) + ' %</span></div>' +
            '<div class="ov-row"><label class="ov-label" for="ov-sat-range">Цвет</label>' +
              '<input type="range" id="ov-sat-range" min="1" max="100" step="1" value="' + clampInt(ov.color_percent, 1, 100) + '" data-ov-range="color_percent">' +
              '<span class="ov-val" data-ov-out="color_percent">' + clampInt(ov.color_percent, 1, 100) + ' %</span></div>' +
            '<div class="ov-color-row"><label class="ov-label" for="ov-color-input">Оттенок</label>' +
              '<input type="color" id="ov-color-input" value="' + escAttr(hex) + '" data-ov-color aria-label="Цвет оверлея">' +
              '<span class="ov-hex" data-ov-hex>' + esc(hex) + '</span>' +
              '<div class="ov-presets">' + OV_PRESETS.map(function (p) {
                return '<button type="button" class="preset-btn" data-ov-preset="' + p[0] + '" data-color="' + p[0] + '" aria-pressed="' + (hex === p[0] ? 'true' : 'false') + '" title="' + escAttr(p[1] + ' · ' + p[2] + ' · ' + p[0]) + '"><span class="preset-swatch" aria-hidden="true"></span>' + p[1] + '</button>';
              }).join('') + '</div></div>' +
            '<p class="hint">Насыщенность 1% делает заливку серой, 100% — полностью выбранный цвет. Прозрачность задаёт альфу всего столба. Зарядка и ≤20% подсвечиваются тёплым янтарным, ≤10% без зарядки — красным.</p>' +
            '<div class="ov-subhead"><span>Тема оверлея</span></div>' +
            '<div class="ov-row"><span class="ov-label">Оформление</span>' +
              '<div class="seg" role="group" aria-label="Тема оверлея">' + [['auto', 'Авто'], ['dark', 'Тёмная'], ['light', 'Светлая']].map(function (t) {
                const on = (ov.theme || 'auto') === t[0];
                return '<button type="button" class="seg-btn' + (on ? ' is-active' : '') + '" data-ov-theme="' + t[0] + '" aria-pressed="' + (on ? 'true' : 'false') + '">' + t[1] + '</button>';
              }).join('') + '</div></div>' +
          '</div>' +
          '<div class="card">' +
            '<h2 class="ov-section-title">Поведение</h2>' +
            '<div class="toggle-list">' +
              overlayToggle('visible', 'visible', 'Показать оверлей', 'Столб заряда виден поверх всех окон и не мешает кликам.', ov.visible !== false) +
              overlayToggle('breathing', 'breathing', 'Дыхание при ≤10%', 'Медленно пульсировать, когда заряд опустился до 10% и ниже.', !!ov.breathing) +
              overlayToggle('hide', 'hide_in_games', 'Скрывать в полноэкранных играх', 'Не показывать оверлей, когда активна полноэкранная игра.', !!ov.hide_in_games) +
            '</div>' +
          '</div>' +
          '<div class="card">' +
            '<h2 class="ov-section-title">Положение</h2>' +
            '<p class="card-desc">Основной способ — перетаскивание на превью слева (или клавиши ←/→ на выбранном столбе). Поле X, превью и реальный столб синхронизированы; пустое поле X — правый край основного экрана.</p>' +
            '<div class="ov-pos-grid ov-pos-grid-one">' +
              '<label class="mini-field"><span>X, px</span><input type="number" class="input" step="1" data-ov-coord="x" value="' + (ov.x == null ? '' : escAttr(String(ov.x))) + '" placeholder="авто (правый край)"></label>' +
            '</div>' +
            '<p class="hint" data-ov-monitor>' + esc(overlayMonitorHint(ov)) + '</p>' +
            '<div class="ov-pos-actions">' +
              '<button type="button" class="btn btn-soft" id="btn-ov-move">' + ICON.move + '<span>' + (state.overlayMoveBusy ? 'Режим перемещения…' : 'На реальном экране') + '</span></button>' +
              '<span class="hint">Дополнительно: перетаскивание живого столба мышью на 15 секунд (по горизонтали, включая другой монитор).</span>' +
            '</div>' +
          '</div>' +
          '<details class="card ov-tester-fold" id="tester-card">' +
            '<summary><span class="ov-fold-head"><span class="ov-section-title">Окно тестера ввода</span>' +
              '<span class="hint">Полупрозрачная панель поверх всех окон показывает нажатия геймпада. Откройте, чтобы включить и настроить.</span></span></summary>' +
            '<div class="ov-fold-body">' +
            '<p class="card-desc">Небольшая полупрозрачная панель поверх всех окон (клики проходят сквозь неё, фокус не забирается): показывает, что вы нажали на геймпаде. Новые события появляются сверху, каждое держится 2,5 с и плавно гаснет; старые исчезают снизу. Скрывается в handoff, пассивном режиме и при запущенном DOOM.</p>' +
            '<div class="toggle-list">' +
              '<label class="switch-row"><span class="switch"><input type="checkbox" data-tester-toggle="visible"' + (tst.visible ? ' checked' : '') + '><span class="switch-track"></span></span>' +
                '<span class="switch-copy"><b>Показывать окно тестера ввода</b><small>Кнопки, □-хорды, системные сочетания и распознанные жесты — как индикатор проверки ввода.</small></span></label>' +
            '</div>' +
            '<div class="ov-row"><label class="ov-label" for="tester-opacity-range">Непрозрачность</label>' +
              '<input type="range" id="tester-opacity-range" min="20" max="100" step="1" value="' + clampInt(tst.opacity, 20, 100) + '" data-tester-range="opacity">' +
              '<span class="ov-val" data-tester-out="opacity">' + clampInt(tst.opacity, 20, 100) + ' %</span></div>' +
            '<p class="hint">По умолчанию 80 %: панель читается на любом фоне, но не перекрывает содержимое под ней. Текст и события — на русском.</p>' +
            '<div class="ov-subhead"><span>Положение окна</span></div>' +
            '<p class="hint" id="tester-pos">' + esc(testerPosText(tst)) + '</p>' +
            '<div class="ov-pos-actions">' +
              '<button type="button" class="btn btn-primary" id="btn-tester-move">' + ICON.move + '<span>Переместить окно</span></button>' +
              '<button type="button" class="btn btn-soft" id="btn-tester-reset"' + (tst.x == null && tst.y == null ? ' disabled' : '') + '>Сбросить позицию</button>' +
            '</div>' +
            '<p class="hint">Кнопка включает режим перемещения на 15 секунд: удерживайте <b>L1 + L2 + □ + ×</b> (не меньше 0,12 с) и ведите <b>левый стик</b>; отпустите любую из четырёх кнопок — окно зафиксируется. В это время обычные действия кнопок, курсор и жесты приостановлены, поэтому случайных Alt+Tab, Telegram или кликов нет.</p>' +
            '</div>' +
          '</details>' +
        '</div>' +
      '</div>';
    syncOverlayControls();
  }

  function syncOverlayControls() {
    const host = $('#screen-overlay'); if (!host || !state.config) return;
    const ov = overlayCfg();
    $$('[data-ov-range]', host).forEach(function (el) {
      const k = el.dataset.ovRange;
      el.value = String(clampInt(ov[k], num(el.min, 0), num(el.max, 100)));
      syncRanges(el.parentNode);
    });
    const wn = $('[data-ov-num="width"]', host);
    if (wn) wn.value = String(clampInt(ov.width, OV_MIN_WIDTH, 100));
    $$('[data-ov-out]', host).forEach(function (el) {
      const k = el.dataset.ovOut;
      const b = k === 'opacity' ? [5, 100] : [1, 100];
      el.textContent = clampInt(ov[k], b[0], b[1]) + ' %';
    });
    const hex = normalizeHex(ov.color);
    const ci = $('[data-ov-color]', host); if (ci) ci.value = hex;
    const hx = $('[data-ov-hex]', host); if (hx) hx.textContent = hex;
    $$('[data-ov-preset]', host).forEach(function (b) {
      const on = normalizeHex(b.dataset.ovPreset) === hex;
      b.setAttribute('aria-pressed', on ? 'true' : 'false');
    });
    $$('[data-ov-theme]', host).forEach(function (b) {
      const on = b.dataset.ovTheme === (ov.theme || 'auto');
      b.classList.toggle('is-active', on);
      b.setAttribute('aria-pressed', on ? 'true' : 'false');
    });
    $$('[data-ov-toggle]', host).forEach(function (el) {
      el.checked = !!ov[el.dataset.ovToggle];
    });
    $$('[data-ov-coord]', host).forEach(function (el) {
      const v = ov[el.dataset.ovCoord];
      el.value = v == null ? '' : String(v);
    });
    const mon = $('[data-ov-monitor]', host);
    if (mon) mon.textContent = overlayMonitorHint(ov);
    syncOverlayMoveBtn();
    updateOverlayPreview();
    syncTesterControls();
  }

  function syncTesterControls() {
    const host = $('#screen-overlay'); if (!host || !state.config) return;
    const t = testerCfg();
    $$('[data-tester-range]', host).forEach(function (el) {
      const v = clampInt(t.opacity, 20, 100);
      el.value = String(v);
      syncRanges(el.parentNode);
    });
    $$('[data-tester-toggle]', host).forEach(function (el) {
      if (el.dataset.testerToggle === 'visible') el.checked = !!t.visible;
    });
    $$('[data-tester-out]', host).forEach(function (el) {
      if (el.dataset.testerOut === 'opacity') el.textContent = clampInt(t.opacity, 20, 100) + ' %';
    });
    const pos = $('#tester-pos', host); if (pos) pos.textContent = testerPosText(t);
    const reset = $('#btn-tester-reset', host);
    if (reset) reset.disabled = !(t.x != null || t.y != null);
  }

  function syncOverlayMoveBtn() {
    const b = $('#btn-ov-move'); if (!b) return;
    b.disabled = !!state.overlayMoveBusy;
    b.innerHTML = ICON.move + '<span>' + (state.overlayMoveBusy ? 'Режим перемещения…' : 'На реальном экране') + '</span>';
  }

  function ovGeoLocal(ov) {
    const g = (state.display && state.display.overlay_geo) || {};
    const w = clampInt(ov.width, OV_MIN_WIDTH, 100);
    const vx = Number(g.vx) || 0, vw = Math.max(100, Number(g.vw) || 1920);
    const pr = typeof g.pr === 'number' ? g.pr : (vx + vw);
    const pl = typeof g.pl === 'number' ? g.pl : vx;
    const gx = ov.x == null ? Math.max(vx, pr - w) : Math.max(vx, Math.min(Number(ov.x) || 0, vx + vw - w));
    return { gx: Math.round(gx), w: w, capW: Math.max(w, 20), vx: vx, vw: vw, pl: pl, pr: pr, span: Math.max(1, vw - w) };
  }
  function ovPreviewLeft(gx, geo, stageW) {
    const travel = Math.max(1, stageW - geo.capW);
    const f = geo.span > 0 ? Math.max(0, Math.min(1, (gx - geo.vx) / geo.span)) : 1;
    return f * travel;
  }
  function applyOverlayPreviewClientX(stage, clientX) {
    const ov = overlayMut();
    const sr = stage.getBoundingClientRect();
    const geo = ovGeoLocal(ov);
    const travel = Math.max(1, sr.width - geo.capW);
    const leftPx = Math.max(0, Math.min(travel, clientX - sr.left - geo.capW / 2));
    const gx = Math.round(geo.vx + (leftPx / travel) * geo.span);
    ov.x = Math.max(geo.vx, Math.min(geo.vx + geo.span, gx));
    updateOverlayPreview();
  }

  function updateOverlayPreview() {
    const stage = $('#ov-stage'); if (!stage) return;
    const ov = overlayCfg();
    const d = state.display || {};
    const b = d.battery;
    const has = !!(b && typeof b.percent === 'number' && isFinite(b.percent));
    const pct = has ? clampInt(b.percent, 1, 100) : null;
    const w = clampInt(ov.width, OV_MIN_WIDTH, 100);
    const op = clampInt(ov.opacity, 5, 100) / 100;
    const sat = clampInt(ov.color_percent, 1, 100);
    const hex = normalizeHex(ov.color);
    const theme = (ov.theme === 'dark' || ov.theme === 'light') ? ov.theme : 'auto';
    const cap = $('#ov-capsule');
    stage.dataset.theme = theme;
    stage.classList.toggle('is-off', ov.visible === false);
    const note = $('#ov-off-note'); if (note) note.hidden = ov.visible !== false;
    const charging = !!(b && b.state === 'charging');
    if (cap) {
      const geo = ovGeoLocal(ov);
      const sr = stage.getBoundingClientRect();
      const leftPx = ovPreviewLeft(geo.gx, geo, sr.width || stage.clientWidth || 640);
      cap.style.setProperty('--ov-w', geo.capW + 'px');
      cap.style.left = leftPx.toFixed(1) + 'px';
      cap.style.right = 'auto';
      cap.setAttribute('aria-valuemin', '0');
      cap.setAttribute('aria-valuemax', '100');
      const posPct = Math.round((leftPx / Math.max(1, (sr.width || 640) - geo.capW)) * 100);
      cap.setAttribute('aria-valuenow', String(Math.max(0, Math.min(100, posPct))));
      cap.setAttribute('aria-valuetext', 'X = ' + geo.gx + ' px');
      cap.style.setProperty('--ov-color', hex);
      cap.style.setProperty('--ov-sat', sat + '%');
      cap.style.setProperty('--ov-op', op.toFixed(2));
      cap.style.setProperty('--ov-pct', String(pct == null ? 0 : pct));
      cap.classList.toggle('is-compact', w < 64);
      cap.classList.toggle('is-charging', charging);
      cap.classList.toggle('is-breathing', !!(pct != null && pct <= 10 && ov.breathing));
      const text = pct == null ? '—' : (pct + '%');
      setText($('#ov-text'), text);
      cap.setAttribute('aria-label', pmL('Столб заряда — перетащите для выбора X: ', 'Charge bar — drag to choose X: ') + geo.gx + ' px' + (pct == null ? '' : ', ' + pct + '%'));
      setText($('#ov-pos-badge'), 'X: ' + geo.gx + ' px' + (ov.x == null ? (uiLang() === 'en' ? ' (auto)' : ' (авто)') : ''));
      const xf = $('#screen-overlay [data-ov-coord="x"]');
      if (xf && document.activeElement !== xf) xf.value = ov.x == null ? '' : String(ov.x);
      const mon = $('#screen-overlay [data-ov-monitor]');
      if (mon) setText(mon, overlayMonitorHint(ov));
    }
    setText($('#ov-size'), w + ' px');
    setText($('#ov-fmt'), 'Во весь экран');
    let battText = 'нет данных';
    if (pct != null) {
      battText = pct + ' %';
      if (charging) battText += ' · зарядка';
      else if (b && b.state === 'charged') battText += ' · заряжен';
      else if (b && b.state === 'discharging') battText += ' · разряд';
    }
    setText($('#ov-batt'), battText);
  }

  function onOverlayStagePointerDown(e) {
    const stage = e.target.closest && e.target.closest('#ov-stage');
    if (!stage || !state.config) return;
    if (e.pointerType === 'mouse' && e.button !== 0) return;
    e.preventDefault();
    state._ovStageDrag = { id: e.pointerId, stage: stage };
    stage.classList.add('is-dragging');
    try { stage.setPointerCapture(e.pointerId); } catch (_) {}
    applyOverlayPreviewClientX(stage, e.clientX);
  }
  function onOverlayStagePointerMove(e) {
    const d = state._ovStageDrag;
    if (!d || d.id !== e.pointerId) return;
    e.preventDefault();
    applyOverlayPreviewClientX(d.stage, e.clientX);
  }
  function onOverlayStagePointerEnd(e) {
    const d = state._ovStageDrag;
    if (!d || d.id !== e.pointerId) return;
    state._ovStageDrag = null;
    try { d.stage.releasePointerCapture(e.pointerId); } catch (_) {}
    const stage = $('#ov-stage'); if (stage) stage.classList.remove('is-dragging');
    scheduleSave();
    flushSaveNow();
  }
  function onOverlayStageKeyDown(e) {
    const cap = e.target.closest && e.target.closest('#ov-capsule');
    if (!cap || !state.config) return;
    const ov = overlayMut();
    const geo = ovGeoLocal(ov);
    const step = e.shiftKey ? 50 : 10;
    let gx = null;
    if (e.key === 'ArrowLeft') gx = geo.gx - step;
    else if (e.key === 'ArrowRight') gx = geo.gx + step;
    else if (e.key === 'Home') gx = geo.pl;
    else if (e.key === 'End') { ov.x = null; updateOverlayPreview(); scheduleSave(); e.preventDefault(); return; }
    else return;
    ov.x = Math.max(geo.vx, Math.min(geo.vx + geo.span, Math.round(gx)));
    e.preventDefault();
    updateOverlayPreview();
    scheduleSave();
  }

  function onWallpaperTuneInput(e) {
    const el = e.target;
    if (!el || !el.matches || !state.config) return;
    if (el.matches('[data-wp-range]')) {
      const k = el.dataset.wpRange;
      const min = k === 'ui_wallpaper_blur' ? 0 : 15;
      const max = k === 'ui_wallpaper_blur' ? 30 : 100;
      const v = clampInt(parseInt(el.value, 10), min, max);
      state.config.app[k] = v;
      const minR = num(el.min, min), maxR = num(el.max, max);
      el.style.setProperty('--fill', (maxR > minR ? ((v - minR) / (maxR - minR)) * 100 : 0).toFixed(1) + '%');
      const out = $('[data-wp-out="' + k + '"]');
      if (out) setIfDiff(out, v + (k === 'ui_wallpaper_blur' ? ' px' : ' %'));
      syncWallpaperVisualSettings();
      scheduleSave();
      return;
    }
    if (e.type === 'change' && el.matches('[data-wp-toggle]')) {
      state.config.app[el.dataset.wpToggle] = !!el.checked;
      syncWallpaperVisualSettings();
      scheduleSave();
    }
  }

  function onOverlayInput(e) {
    const el = e.target;
    if (!el || !el.matches || !state.config) return;
    const ov = overlayMut();
    if (el.matches('[data-ov-range]')) {
      const k = el.dataset.ovRange;
      const v = parseInt(el.value, 10);
      if (!isFinite(v)) return;
      if (k === 'width') { ov.width = clampInt(v, OV_MIN_WIDTH, 100); const wn = $('#screen-overlay [data-ov-num="width"]'); if (wn) wn.value = String(ov.width); }
      else if (k === 'opacity') { ov.opacity = clampInt(v, 5, 100); const out = $('#screen-overlay [data-ov-out="opacity"]'); if (out) out.textContent = ov.opacity + ' %'; }
      else if (k === 'color_percent') { ov.color_percent = clampInt(v, 1, 100); const out = $('#screen-overlay [data-ov-out="color_percent"]'); if (out) out.textContent = ov.color_percent + ' %'; }
      else return;
      const min = num(el.min, 0), max = num(el.max, 100);
      el.style.setProperty('--fill', (max > min ? clamp((Number(el.value) - min) / (max - min) * 100, 0, 100) : 0).toFixed(1) + '%');
      updateOverlayPreview();
      scheduleSave();
      return;
    }
    if (el.matches('[data-tester-range]')) {
      const t = testerMut();
      if (el.dataset.testerRange !== 'opacity') return;
      const v = clampInt(parseInt(el.value, 10), 20, 100);
      if (!isFinite(v)) return;
      t.opacity = v;
      const out = $('#screen-overlay [data-tester-out="opacity"]'); if (out) out.textContent = v + ' %';
      const min = num(el.min, 0), max = num(el.max, 100);
      el.style.setProperty('--fill', (max > min ? clamp((v - min) / (max - min) * 100, 0, 100) : 0).toFixed(1) + '%');
      scheduleSave();
      return;
    }
    if (el.matches('[data-ov-color]')) {
      const hex = normalizeHex(el.value);
      ov.color = hex;
      const hx = $('#screen-overlay [data-ov-hex]'); if (hx) hx.textContent = hex;
      $$('#screen-overlay [data-ov-preset]').forEach(function (b) { b.setAttribute('aria-pressed', normalizeHex(b.dataset.ovPreset) === hex ? 'true' : 'false'); });
      updateOverlayPreview();
      scheduleSave();
    }
  }

  function onOverlayChange(e) {
    const el = e.target;
    if (!el || !el.matches || !state.config) return;
    const ov = overlayMut();
    if (el.matches('[data-ov-num="width"]')) {
      const raw = String(el.value || '').trim();
      const v = parseInt(raw, 10);
      if (!raw || !isFinite(v)) { el.value = String(clampInt(ov.width, OV_MIN_WIDTH, 100)); return; }
      ov.width = clampInt(v, OV_MIN_WIDTH, 100);
      el.value = String(ov.width);
      const rg = $('#screen-overlay [data-ov-range="width"]');
      if (rg) { rg.value = String(ov.width); syncRanges(rg.parentNode); }
      updateOverlayPreview();
      scheduleSave();
      return;
    }
    if (el.matches('[data-tester-toggle]')) {
      const t = testerMut();
      if (el.dataset.testerToggle === 'visible') t.visible = !!el.checked;
      scheduleSave();
      return;
    }
    if (el.matches('[data-ov-toggle]')) {
      const k = el.dataset.ovToggle;
      ov[k] = !!el.checked;
      updateOverlayPreview();
      scheduleSave();
      return;
    }
    if (el.matches('[data-ov-coord]')) {
      const k = el.dataset.ovCoord;
      const raw = String(el.value || '').trim();
      if (!raw) {
        ov[k] = null;
      } else {
        const v = Number(raw);
        if (!isFinite(v)) { el.value = ov[k] == null ? '' : String(ov[k]); return; }
        ov[k] = Math.round(v);
        el.value = String(ov[k]);
      }
      const mon = $('#screen-overlay [data-ov-monitor]');
      if (mon) mon.textContent = overlayMonitorHint(ov);
      updateOverlayPreview();
      scheduleSave();
    }
  }

  function onOverlayClick(e) {
    const preset = e.target.closest('[data-ov-preset]');
    if (preset) {
      const ov = overlayMut();
      const hex = normalizeHex(preset.dataset.ovPreset);
      ov.color = hex;
      const ci = $('#ov-color-input'); if (ci) ci.value = hex;
      const hx = $('#screen-overlay [data-ov-hex]'); if (hx) hx.textContent = hex;
      $$('#screen-overlay [data-ov-preset]').forEach(function (b) { b.setAttribute('aria-pressed', b === preset ? 'true' : 'false'); });
      updateOverlayPreview();
      scheduleSave();
      return;
    }
    const themeBtn = e.target.closest('[data-ov-theme]');
    if (themeBtn) {
      const ov = overlayMut();
      const t = themeBtn.dataset.ovTheme;
      ov.theme = (t === 'dark' || t === 'light') ? t : 'auto';
      $$('#screen-overlay [data-ov-theme]').forEach(function (b) {
        const on = b.dataset.ovTheme === ov.theme;
        b.classList.toggle('is-active', on);
        b.setAttribute('aria-pressed', on ? 'true' : 'false');
      });
      updateOverlayPreview();
      scheduleSave();
      return;
    }
    if (e.target.closest('#btn-ov-move')) { moveOverlay(); return; }
    if (e.target.closest('#btn-tester-move')) { moveTester(); return; }
    if (e.target.closest('#btn-tester-reset')) { resetTesterPosition(); return; }
  }

  async function moveTester() {
    if (state.testerMoveBusy || state.sessionExpired) return;
    state.testerMoveBusy = true;
    try {
      const resp = await api('/api/tester/move', { method: 'POST' });
      if (typeof resp.cfg_seq === 'number') state._cfgSeq = resp.cfg_seq;
      const t = testerMut(); t.visible = true;
      const sw = $('#screen-overlay [data-tester-toggle="visible"]'); if (sw) sw.checked = true;
      makeToast('Режим перемещения на 15 с: удерживайте L1+L2+□+× и ведите левый стик; отпустите любую кнопку — окно зафиксируется', 'info', 8000);
    } catch (err) {
      if (!err.unauthorized) makeToast('Не удалось включить режим перемещения: ' + err.message, 'error', 6000);
    }
    state.testerMoveBusy = false;
  }

  function resetTesterPosition() {
    const t = testerMut();
    t.x = null; t.y = null;
    syncTesterControls();
    scheduleSave();
    makeToast('Позиция окна тестера сброшена на значение по умолчанию', 'info', 3000);
  }

  async function moveOverlay() {
    if (state.overlayMoveBusy || state.sessionExpired) return;
    state.overlayMoveBusy = true;
    syncOverlayMoveBtn();
    try {
      const resp = await api('/api/overlay/move', { method: 'POST' });
      if (typeof resp.cfg_seq === 'number') state._cfgSeq = resp.cfg_seq;
      makeToast('Перетащите столб мышью по горизонтали; отпустите кнопку, чтобы закрепить', 'info', 7000);
    } catch (err) {
      if (!err.unauthorized) makeToast('Не удалось включить режим перемещения: ' + err.message, 'error', 6000);
    }
    state.overlayMoveBusy = false;
    syncOverlayMoveBtn();
  }

  /* ====================================================================== *
   *  SYSTEM SCREEN
   * ====================================================================== */
  function fmtMb(v) {
    if (v == null || !isFinite(Number(v))) return '—';
    let mb = Number(v);
    if (mb > 100000) mb = mb / 1048576;
    return mb.toLocaleString('ru-RU', { minimumFractionDigits: 1, maximumFractionDigits: 1 }) + ' МБ';
  }
  function kvRow(label, valueHtml, cls) {
    return '<div class="kv"><span class="kv-label">' + label + '</span><span class="kv-val' + (cls ? ' ' + cls : '') + '">' + valueHtml + '</span></div>';
  }
  function systemConnectionHtml() {
    const d = state.display || {};
    const b = d.battery;
    const connected = !!d.connected;
    const tr = d.transport === 'bluetooth' ? 'Bluetooth' : d.transport === 'usb' ? 'USB' : '—';
    let battText = '—';
    if (connected || b) {
      if (b && typeof b.percent === 'number' && isFinite(b.percent)) battText = Math.round(b.percent) + '% · ' + batteryStateLabel(b);
      else battText = connected ? 'нет данных' : '—';
    }
    return '<div class="kv-list">' +
      kvRow('Геймпад', '<span class="kv-dot" aria-hidden="true"></span>' + (connected ? esc(controllerName() + (uiLang() === 'en' ? ' connected' : ' подключён')) : (uiLang() === 'en' ? 'not found' : 'не найден')), connected ? 'is-ok' : 'is-warn') +
      kvRow('Транспорт', connected ? esc(tr) : '—') +
      kvRow('Режим HID', !connected ? '—' : (d.full_mode === false ? 'простой (BT simple)' : 'полный'), (connected && d.full_mode === false) ? 'is-warn' : '') +
      kvRow('Батарея', esc(battText), (b && typeof b.percent === 'number' && b.percent <= 20) ? 'is-warn' : '') +
      kvRow('Режим работы', esc(modeLabel(d.mode || 'normal'))) +
      kvRow('Активный профиль', esc((d.active_profile_name || d.active_profile || '—') + (d.manual ? ' · вручную' : ' · авто'))) +
      kvRow('Версия сервиса', esc(state.version ? 'v' + String(state.version).replace(/^v/i, '') + (state.versionLabel ? ' (' + state.versionLabel + ')' : '') : '—')) +
      '</div>' +
      '<div class="sys-find-row"><button type="button" class="btn btn-soft btn-sm" data-find-gamepad="1" aria-pressed="false">Найти геймпад</button>' +
      '<span class="hint">SOS-вибрация 6 повторов × 5 с; остановить — любая кнопка геймпада или эта кнопка.</span></div>';
  }
  function securityStatusHtml() {
    const d = state.display || {};
    const ac = d.anti_cheat || {};
    const detected = Array.isArray(ac.detected) ? ac.detected.filter(Boolean) : [];
    const passive = !!ac.passive || d.mode === 'passive';
    if (detected.length || passive) {
      return '<div class="sec-status is-danger"><span class="status-dot" aria-hidden="true"></span><div><b>Обнаружен античит' + (detected.length ? ': ' + esc(detected.join(', ')) : '') + '</b>' +
        '<small>Ввод отпущен, активен пассивный режим. Он отключится автоматически, когда античит перестанет работать. Обхода нет.</small></div></div>';
    }
    return '<div class="sec-status is-ok"><span class="status-dot" aria-hidden="true"></span><div><b>Античиты не обнаружены</b>' +
      '<small>Проверяются EAC, BattlEye, Vanguard и FACEIT. При обнаружении сервис сразу переходит в пассивный режим и отпускает ввод.</small></div></div>';
  }
  function uipiHtml() {
    const u = reasonForUipi();
    if (u.active) {
      return '<div class="callout callout-warn" id="sys-uipi">' + ICON.warn + '<div><b>' + esc(u.title) + '.</b> ' + esc(u.text) +
        ' <b>Что делать:</b> перейдите в окно, запущенное без прав администратора; если программе права нужны — запустите DualSense Mouse от имени администратора (в окнах того же уровня ввод заработает, но не на экране UAC). Запрос UAC подтверждайте физической мышью или клавиатурой — после ответа управление вернётся само.</div></div>';
    }
    if (u.recent) {
      return '<div class="callout callout-info" id="sys-uipi">' + ICON.info + '<div><b>Ввод недавно блокировался Windows.</b> ' + esc(u.recentText) + ' Ограничение действует только пока активно повышенное окно или открыт запрос UAC.</div></div>';
    }
    return '<div class="callout callout-muted" id="sys-uipi">' + ICON.info + '<div><b>Ограничение Windows (UIPI и UAC).</b> Windows не пропускает синтетический ввод в окна, запущенные от имени администратора, и на экран запроса UAC. Обычно это не мешает: браузеры, проводник и игры работают с обычными правами. Когда ограничение действует, над разделами появляется баннер с подсказкой, а здесь — активный статус. Сервис не обходит это ограничение.</div></div>';
  }
  function stickEchoText(mode) {
    return mode === 'right'
      ? 'Сейчас: курсор — правый стик · прокрутка — левый стик. Жесты в браузере: удерживайте □ и ведите левый стик.'
      : 'Сейчас: курсор — левый стик · прокрутка — правый стик. Жесты в браузере: удерживайте □ и ведите левый стик.';
  }
  function stickModeFromConfig() {
    const a = state.config && state.config.app;
    return a && a.mouse_stick === 'right' ? 'right' : 'left';
  }
  function updateStickRoles() {
    const right = stickModeFromConfig() === 'right';
    setText($('#live-lstick-role'), right ? 'прокрутка' : 'курсор');
    setText($('#live-rstick-role'), right ? 'курсор' : 'прокрутка');
  }
  function enabledHintText() {
    const mode = (state.display && state.display.mode) || 'normal';
    if (mode === 'paused') return 'Ввод приостановлен. Геймпад продолжает опрашиваться, настройки доступны.';
    if (mode === 'passive') return 'Ввод удерживается пассивным режимом античита.';
    return 'Эмуляция активна: геймпад управляет курсором и клавиатурой.';
  }

  function renderSystemScreen() {
    const host = $('#screen-system'); if (!host || !state.config) return;
    const app = Object.assign({ selection_source: 'cursor', log_level: 'info', keepalive_bt: true, prefer_bt: true, ui_theme: 'auto', mouse_stick: 'left', browser_gestures: true }, state.config.app || {});
    const stickMode = app.mouse_stick === 'right' ? 'right' : 'left';
    const au = Object.assign({ enabled: false, tray: true, command: '' }, state.autostart || {});
    const sv = state.save || {};
    const mem = state.memory;
    const relocPath = state.relocatePath != null ? state.relocatePath : (sv.path || '');
    const busyReloc = state.relocateBusy || state.browseBusy;
    const effectsSeg = [['auto', 'Авто'], ['on', 'Вкл'], ['off', 'Выкл']].map(function (t) {
      const on = (app.ui_effects || 'auto') === t[0];
      return '<button type="button" class="seg-btn' + (on ? ' is-active' : '') + '" data-app-effects="' + t[0] + '" aria-pressed="' + (on ? 'true' : 'false') + '">' + t[1] + '</button>';
    }).join('');
    const variantSeg = [['classic', 'Classic', 'Лёгкая и быстрая классическая оболочка (по умолчанию)'], ['playstation', 'PlayStation', 'Оболочка в духе PlayStation: плитки, виджеты, визуализатор и заставка']].map(function (v) {
      const on = (app.ui_variant || 'classic') === v[0];
      return '<button type="button" class="seg-btn' + (on ? ' is-active' : '') + '" data-shell-variant="' + v[0] + '" aria-pressed="' + (on ? 'true' : 'false') + '" title="' + v[2] + '">' + v[1] + '</button>';
    }).join('');
    const memHint = state.memoryAt
      ? ('Замер после выгрузки в ' + state.memoryAt + '. Working Set и Private — память процесса сервиса после трима.')
      : 'Значения появятся после нажатия «Выгрузить UI из памяти». Закрытие вкладки тоже запускает выгрузку UI из памяти.';
    const musicMode = app.music_mode || 'off';
    const musicSource = app.music_source || 'auto';
    const musicVol = Math.max(0, Math.min(100, parseInt(app.music_volume, 10) || 0));
    const musicGain = Number.isFinite(Number(app.music_layer_gain)) ? Number(app.music_layer_gain) : 0.75;
    const musicVolOpts = [0, 10, 20, 30, 40, 50, 60, 70, 80, 90, 100].map(function (v) {
      return '<option value="' + v + '"' + (musicVol === v ? ' selected' : '') + '>' + v + '%</option>';
    }).join('');
    const musicGainOpts = [0.25, 0.5, 0.75, 0.9, 1].map(function (v) {
      const on = Math.abs(musicGain - v) < 0.02;
      return '<option value="' + v + '"' + (on ? ' selected' : '') + '>' + Math.round(v * 100) + '%</option>';
    }).join('');

    host.innerHTML =
      '<div class="sys-grid">' +

        '<div class="card sys-card sys-span2" id="sys-file-card">' +
          '<div class="card-head"><div><div class="eyebrow">Настройки</div><h2 class="card-title">Файл настроек</h2>' +
            '<p class="card-desc">Все изменения сохраняются автоматически. Здесь можно скопировать путь или перенести файл в другую папку.</p></div>' +
            '<span class="icon-badge" aria-hidden="true"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M3.5 7.5A2.5 2.5 0 0 1 6 5h3.6l2 2.2H18a2.5 2.5 0 0 1 2.5 2.5v7.8A2.5 2.5 0 0 1 18 20H6a2.5 2.5 0 0 1-2.5-2.5V7.5Z"/></svg></span></div>' +
          '<div class="path-box"><span class="path-label">Текущий путь</span>' +
            '<code class="path-code" id="sys-path">' + esc(sv.path || '—') + '</code>' +
            '<div class="path-actions">' +
              '<button type="button" class="btn btn-soft btn-sm" data-sys="copy-path"' + (sv.path ? '' : ' disabled') + '>' + ICON.copy + 'Копировать путь</button>' +
              '<button type="button" class="btn btn-soft btn-sm" data-sys="default-path"' + (sv.default_path ? '' : ' disabled') + ' title="Подставить путь по умолчанию в поле нового пути">По умолчанию</button>' +
            '</div></div>' +
          '<details class="sys-subfold" id="sys-relocate-fold"' + ((state.relocateConfirm || state.relocateError || busyReloc) ? ' open' : '') + '><summary><span class="sys-fold-title">Перенести файл настроек</span><span class="sys-fold-hint">Новый путь, обзор папки и подтверждение переноса</span></summary><div class="sys-subfold-body">' +
          '<div class="relocate"><label class="mini-field" for="sys-relocate-input"><span>Новый путь</span>' +
            '<div class="relocate-row">' +
              '<input type="text" class="input" id="sys-relocate-input" data-sys="relocate-input" value="' + escAttr(relocPath) + '" placeholder="C:\\Папка\\для\\настроек" spellcheck="false" autocomplete="off"' + (busyReloc ? ' disabled' : '') + '>' +
              '<button type="button" class="btn btn-soft" data-sys="browse"' + (busyReloc ? ' disabled' : '') + '>' + (state.browseBusy ? 'Ожидание диалога…' : 'Обзор…') + '</button>' +
              '<button type="button" class="btn btn-primary" data-sys="relocate"' + (busyReloc ? ' disabled' : '') + '>' + (state.relocateBusy ? 'Перенос…' : 'Перенести…') + '</button>' +
            '</div></label>' +
            '<div class="field-error" id="sys-reloc-error" role="alert"' + (state.relocateError ? '' : ' hidden') + '>' + esc(state.relocateError || '') + '</div>' +
            (state.relocateConfirm
              ? '<div class="confirm-box" id="sys-reloc-confirm"><span>Перенести настройки в <code class="inline-code">' + esc(String(state.relocatePath || '').trim()) + '</code>? Текущий файл останется как резервная копия.</span>' +
                '<span class="confirm-actions"><button type="button" class="btn btn-primary btn-sm" data-sys="relocate-confirm">Да, перенести</button><button type="button" class="btn btn-ghost btn-sm" data-sys="relocate-cancel">Отмена</button></span></div>'
              : '') +
            '<p class="hint">По умолчанию: <code class="inline-code">' + esc(sv.default_path || '—') + '</code>. «Обзор…» открывает системный диалог выбора папки (окно сервиса может появиться поверх браузера). Если папка недоступна для записи, путь не изменится.</p>' +
          '</div></div></details>' +
        '</div>' +

        '<div class="card sys-card" id="sys-input-card">' +
          '<div class="card-head"><div><h2 class="card-title">Ввод</h2><p class="card-desc">Что эмулирует сервис, как выбирается профиль и стик курсора.</p></div></div>' +
          '<label class="switch-row"><span class="switch"><input type="checkbox" id="sys-enabled"' + (!isPaused() ? ' checked' : '') + (state.enabledBusy ? ' disabled' : '') + '><span class="switch-track"></span></span>' +
            '<span class="switch-copy"><b>Ввод включён</b><small id="sys-enabled-hint">' + esc(enabledHintText()) + '</small></span></label>' +
          '<div class="form-grid">' +
            '<label class="mini-field"><span>Профиль выбирается по</span><select class="select" data-app-select="selection_source">' +
              '<option value="cursor"' + (app.selection_source === 'cursor' ? ' selected' : '') + '>Окно под курсором</option>' +
              '<option value="foreground"' + (app.selection_source === 'foreground' ? ' selected' : '') + '>Активное окно</option></select>' +
              '<span class="hint">По умолчанию — окно под курсором; если под курсором рабочий стол или панель задач, берётся активное окно.</span></label>' +
            '<label class="mini-field sys-stick-field"><span>Стик курсора</span><select class="select" data-app-select="mouse_stick" id="sys-mouse-stick">' +
              '<option value="left"' + (stickMode === 'left' ? ' selected' : '') + '>Левый стик (по умолчанию)</option>' +
              '<option value="right"' + (stickMode === 'right' ? ' selected' : '') + '>Правый стик</option></select>' +
              '<span class="hint" id="sys-stick-echo">' + esc(stickEchoText(stickMode)) + '</span></label>' +
          '</div>' +
          '<div class="toggle-list">' +
            '<label class="switch-row"><span class="switch"><input type="checkbox" data-app-toggle="keepalive_bt"' + (app.keepalive_bt ? ' checked' : '') + '><span class="switch-track"></span></span>' +
              '<span class="switch-copy"><b>Поддерживать соединение BT</b><small>Периодически отправлять пустые отчёты, чтобы Bluetooth-соединение не засыпало.</small></span></label>' +
            '<label class="switch-row"><span class="switch"><input type="checkbox" data-app-toggle="browser_gestures"' + (app.browser_gestures !== false ? ' checked' : '') + '><span class="switch-track"></span></span>' +
              '<span class="switch-copy"><b>Жесты в браузере: □ + левый стик</b><small>В браузерных профилях: ← назад, → вперёд, →← вернуть вкладку, ↓→ закрыть, ↓↑ обновить, ↑ новая вкладка (как в Яндекс Браузере). Пока □ удерживается, курсор и прокрутка заморожены; жест срабатывает при отпускании □.</small></span></label>' +
          '</div>' +
          '<p class="hint">USB-кабель всегда в приоритете: он даёт полный отчёт (тачпад, заряд) и мгновенное переключение. Bluetooth используется, когда кабель не подключён.</p>' +
        '</div>' +

        '<div class="card sys-card sys-span2" id="sys-look-card">' +
          '<div class="card-head"><div><div class="eyebrow">Оформление</div><h2 class="card-title">Эффекты и обои</h2>' +
            '<p class="card-desc">Тема переключается в шапке (Авто / Солнце / Луна). Здесь — сезонные эффекты и локальные обои Steam.</p></div></div>' +
          '<div class="mini-field sys-shell-variant-field" id="sys-ui-variant-card">' +
            '<span id="sys-ui-variant-label">Оболочка интерфейса</span>' +
            '<div class="seg" role="group" aria-labelledby="sys-ui-variant-label">' + variantSeg + '</div>' +
            '<span class="hint">Classic — лёгкая оболочка по умолчанию. PlayStation — домашние плитки, виджеты, визуализатор и заставка запуска. Настройки, профили и шкурки общие.</span>' +
          '</div>' +
          '<div class="form-grid">' +
            '<div class="mini-field sys-effects-field"><span>Эффекты оформления</span><div class="seg" role="group" aria-label="Эффекты оформления">' + effectsSeg + '</div><span class="hint">Авто — по сезону (снег, дождь, пыльца, листья); Вкл + Авто — снег круглый год; выбранный набор — всегда. Слой не перехватывает клики.</span></div>' +
            '<div class="mini-field sys-effect-theme-field"><span>Набор эффектов</span><select class="select" data-app-select="ui_effect_theme" aria-label="Набор эффектов">' + effectThemeOptionsHtml(normalizeEffectTheme(app.ui_effect_theme)) + '</select><span class="hint" id="sys-effects-note"></span></div>' +
          '</div>' +
          '<div class="sys-clock-preview">' +
            '<div class="dsm-clock dsm-clock--card" id="sys-clock" role="timer" aria-label="Часы">' +
              '<div class="dsm-clock-digits" data-clock-digits aria-hidden="true"></div>' +
              '<div class="dsm-clock-extra" aria-hidden="true"><span class="dsm-clock-day" data-clock-day>—</span><span class="dsm-clock-date" data-clock-date></span></div>' +
            '</div>' +
          '</div>' +
          '<div class="sys-clock-palette-field sys-span2">' + clockControlsHtml('sys', app) + '</div>' +

            '<div class="form-grid sys-wp-tune">' +
              '<div class="mini-field"><span>Размытие обоев (мягкость)</span><div class="wp-tune-line"><input type="range" min="0" max="30" step="1" data-wp-range="ui_wallpaper_blur" aria-label="Размытие обоев"><span class="ov-val" data-wp-out="ui_wallpaper_blur"></span></div><span class="hint">0 px — чёткая картинка без размытия; 8 px — лёгкая мягкость.</span></div>' +
              '<div class="mini-field"><span>Яркость обоев</span><div class="wp-tune-line"><input type="range" min="15" max="100" step="1" data-wp-range="ui_wallpaper_brightness" aria-label="Яркость обоев"><span class="ov-val" data-wp-out="ui_wallpaper_brightness"></span></div><span class="hint">Уменьшите яркость, чтобы фоновая картинка стала темнее и спокойнее.</span></div>' +
            '</div>' +
            '<label class="switch-row sys-wp-tune-toggle"><span class="switch"><input type="checkbox" data-wp-toggle="ui_wallpaper_fullscreen"' + (app.ui_wallpaper_fullscreen !== false ? ' checked' : '') + '><span class="switch-track"></span></span><span class="switch-copy"><b>Растягивать на всё приложение</b><small>Обои идут под верхнюю шапку и левое меню — у их подложек затенение чуть плотнее, чтобы текст оставался читаемым.</small></span></label>' +
          '<div class="mini-field sys-steam-field"><label class="switch-row"><span class="switch"><input type="checkbox" data-app-toggle="ui_steam_wallpaper"' + (app.ui_steam_wallpaper ? ' checked' : '') + '><span class="switch-track"></span></span>' +
            '<span class="switch-copy"><b>Обои Steam (локально)</b><small>Фон из обложки игры за последние 2 недели; локальные файлы Steam, без сети.</small></span></label>' +
            '<span class="hint" id="sys-steam-wallpaper-note"></span><div class="steam-preview" id="sys-steam-preview" hidden><span class="steam-preview-name"></span></div></div>' +
          '<div class="mini-field sys-cwp-field">' + customWallpaperFieldsHtml('sys') + '</div>' +
        '</div>' +

        '<div class="card sys-card" id="sys-music-card">' +
          '<div class="card-head"><div><div class="eyebrow">Аудио</div><h2 class="card-title">Музыка и MusicDirector</h2>' +
            '<p class="card-desc">Режим фоновой музыки, громкость, следование темпу и автоматические переходы. Настройки хранятся в app.music_* и применяются к /api/music/play и MusicDirector.</p></div></div>' +
          '<div class="form-grid">' +
            '<label class="mini-field"><span>Режим музыки</span><select class="select" data-app-select="music_mode">' +
              '<option value="off"' + (musicMode === 'off' ? ' selected' : '') + '>Выкл</option>' +
              '<option value="electronika"' + (musicMode === 'electronika' ? ' selected' : '') + '>Electronika</option>' +
              '<option value="adaptive"' + (musicMode === 'adaptive' ? ' selected' : '') + '>Adaptive</option>' +
              '<option value="tempo_lock"' + (musicMode === 'tempo_lock' ? ' selected' : '') + '>Tempo-lock</option>' +
            '</select></label>' +
            '<label class="mini-field"><span>Источник музыки</span><select class="select" data-app-select="music_source">' +
              '<option value="auto"' + (musicSource === 'auto' ? ' selected' : '') + '>Авто</option>' +
              '<option value="layer"' + (musicSource === 'layer' ? ' selected' : '') + '>Слой в темпе</option>' +
              '<option value="adaptive"' + (musicSource === 'adaptive' ? ' selected' : '') + '>AdaptiveScore</option>' +
              '<option value="external"' + (musicSource === 'external' ? ' selected' : '') + '>Внешний трек</option>' +
            '</select></label>' +
            '<label class="mini-field"><span>Громкость музыки</span><select class="select" data-app-select="music_volume">' + musicVolOpts + '</select></label>' +
            '<label class="mini-field"><span>Громкость слоя</span><select class="select" data-app-select="music_layer_gain">' + musicGainOpts + '</select></label>' +
          '</div>' +
          '<div class="toggle-list">' +
            '<label class="switch-row"><span class="switch"><input type="checkbox" data-app-toggle="music_follow_tempo"' + (app.music_follow_tempo !== false ? ' checked' : '') + '><span class="switch-track"></span></span>' +
              '<span class="switch-copy"><b>Следовать темпу (Follow)</b><small>При смене темпа внешнего трека слой пересчитывается на новой точной сетке (порог max_bpm_error_pct).</small></span></label>' +
            '<label class="switch-row"><span class="switch"><input type="checkbox" data-app-toggle="music_auto_transitions"' + (app.music_auto_transitions !== false ? ' checked' : '') + '><span class="switch-track"></span></span>' +
              '<span class="switch-copy"><b>Автоматические переходы</b><small>MusicDirector применяет смену приоритетов и переходы по границе доли или такта.</small></span></label>' +
          '</div>' +
        '</div>' +

        '<div class="card sys-card" id="sys-autostart-card">' +
          '<div class="card-head"><div><h2 class="card-title">Запуск с Windows</h2><p class="card-desc">Автозагрузка и тихий старт в системном трее. Хранится в <code class="inline-code">HKCU\\…\\Run</code> текущего пользователя; установщик MSI задаёт эти параметры при установке.</p></div></div>' +
          '<div class="toggle-list">' +
            '<label class="switch-row"><span class="switch"><input type="checkbox" id="sys-autostart"' + (au.enabled ? ' checked' : '') + (state.autostartBusy ? ' disabled' : '') + '><span class="switch-track"></span></span>' +
              '<span class="switch-copy"><b>Автозапуск при входе в Windows</b><small>Запускать DualSense Mouse автоматически после входа в систему.</small></span></label>' +
            '<label class="switch-row"><span class="switch"><input type="checkbox" id="sys-tray-start"' + (au.tray ? ' checked' : '') + ((state.autostartBusy || !au.enabled) ? ' disabled' : '') + '><span class="switch-track"></span></span>' +
              '<span class="switch-copy"><b>Запускать в трее (не открывать браузер)</b><small>При автозагрузке программа остаётся в трее без вкладки настроек (аргумент <code class="inline-code">--tray</code>). Ручной запуск по ярлыку по-прежнему открывает настройки.</small></span></label>' +
          '</div>' +
          '<p class="hint" id="sys-autostart-hint">' + esc(au.enabled ? ('Сейчас: «' + String(au.command || 'DualSenseMouse.exe').replace(/^"([^"]+)"(.*)$/, '$1$2') + '»' + (au.tray ? ' — при входе в Windows запуск сразу в трей.' : ' — при входе в Windows откроется браузер с настройками.')) : 'Автозапуск выключен.') + '</p>' +
        '</div>' +

        '<div class="card sys-card" id="sys-security-card">' +
          '<div class="card-head"><div><h2 class="card-title">Безопасность</h2><p class="card-desc">Пассивная защита от античитов, необязательный драйвер и честные ограничения метода.</p></div></div>' +
          '<div id="sys-sec-status">' + securityStatusHtml() + '</div>' +
          '<div class="callout callout-info">' + ICON.info + '<div><b>Без инъекций и хуков.</b> Только SendInput и общее чтение HID: никаких DLL-инъекций, хуков клавиатуры и чтения памяти чужих процессов. Необязательный виртуальный HID-драйвер мыши работает в пользовательском режиме, ставится отдельно, не обходит античиты и при сбое автоматически заменяется на SendInput.</div></div>' +
          uipiHtml() +
          '<div class="callout callout-muted">' + ICON.info + '<div><b>Ограничение метода.</b> Физические L3/R3 и стрелки игра тоже видит — подавить их без драйвера нельзя. Поэтому L3+R3 и «стрелка + свайп» стоит использовать там, где стрелки не заняты.</div></div>' +
        '</div>' +

        '<div class="card sys-card" id="sys-memory-card">' +
          '<div class="card-head"><div><h2 class="card-title">Память</h2><p class="card-desc">Сервис работает в фоне и освобождает ресурсы, когда вкладка закрыта или UI выгружен в трей.</p></div></div>' +
          '<div class="stat-grid">' +
            '<div class="stat"><span class="stat-label">Working Set</span><span class="stat-val">' + esc(fmtMb(mem && mem.working_set)) + '</span></div>' +
            '<div class="stat"><span class="stat-label">Private</span><span class="stat-val">' + esc(fmtMb(mem && mem.private)) + '</span></div>' +
          '</div>' +
          '<p class="hint">' + esc(memHint) + '</p>' +
          '<div class="ov-pos-actions"><button type="button" class="btn btn-soft" data-sys="trim"' + (state.trimBusy ? ' disabled' : '') + '>' + (state.trimBusy ? 'Выгружаем…' : 'Выгрузить UI из памяти') + '</button></div>' +
        '</div>' +

        '<div class="card sys-card sys-span2" id="sys-conn-card">' +
          '<div class="card-head"><div><h2 class="card-title">Подключение</h2><p class="card-desc">Живое состояние геймпада, режим HID и версия сервиса.</p></div></div>' +
          '<div id="sys-conn-body">' + systemConnectionHtml() + '</div>' +
        '</div>' +

        // The DOOM card is revealed only after the hidden secret has been
        // found once (config.doom.discovered); before that the System screen
        // gives no spoilers — only the vague hint on the Gamepad screen.
        (doomDiscovered()
          ? '<div class="card sys-card sys-span2 doom-card" id="sys-doom-card">' +
              '<div class="card-head"><div><div class="eyebrow eyebrow-doom">Секрет раскрыт</div><h2 class="card-title">DOOM</h2>' +
                '<p class="card-desc">Игра работает отдельным процессом; сохранения лежат в %APPDATA%\\DualSenseMouse\\doom\\saves.</p></div>' +
                '<span class="doom-emblem doom-emblem-sm" aria-hidden="true">' + DOOM_ICON + '</span></div>' +
              '<div id="sys-doom-body">' + systemDoomBodyHtml() + '</div>' +
              '<div id="sys-doom-controls" data-sig="' + escAttr(JSON.stringify(doomCfg())) + '">' + systemDoomControlsHtml() + '</div>' +
            '</div>'
          : '') +

        '<div class="card sys-card sys-span2" id="sys-driver-card">' +
          '<div class="card-head"><div><div class="eyebrow">Ввод</div><h2 class="card-title">Драйвер мыши</h2>' +
            '<p class="card-desc">Необязательный виртуальный HID-драйвер DSM (UMDF 2 + VHF, пользовательский режим). Если он не установлен, отключён, дал сбой или запущен античит — мышь автоматически работает через SendInput.</p></div></div>' +
          '<div id="sys-driver-body">' + driverCardBodyHtml(driverStatusInfo(state.display || {})) + '</div>' +
        '</div>' +

        '<div class="card sys-card sys-span2" id="sys-feedback-card">' +
          '<div class="card-head"><div><div class="eyebrow">Геймпад</div><h2 class="card-title">Подсветка, вибрация, триггеры и датчики</h2>' +
            '<p class="card-desc">Эффекты работают только когда управление принадлежит приложению; при передаче игры/паузе/античите подсветка и триггеры возвращаются в нейтральное состояние. По Bluetooth в режиме «Авто» — реальная экономия заряда без периодических отчётов.</p></div></div>' +
          '<div id="sys-feedback-body">' + feedbackCardBodyHtml() + '</div>' +
        '</div>' +

        '<div class="card sys-card sys-span2 battery-card" id="sys-battery-card">' + batteryCardHtml() + '</div>' +

        '<div class="card sys-card sys-span2" id="sys-gyro-card">' +
          '<div class="card-head"><div><div class="eyebrow">Геймпад</div><h2 class="card-title">Гироскоп-прицеливание</h2>' +
            '<p class="card-desc">Наклон DualSense двигает курсор как мышь: сглаживание медленных линий и ускорение на быстрых разворотах. Блок «Проверка направления» показывает, куда пойдёт курсор, и позволяет включить инверсию осей.</p></div></div>' +
          '<div id="sys-gyro-body">' + gyroCardBodyHtml() + '</div>' +
        '</div>' +

        '<div class="card sys-card sys-span2 ext-card" id="sys-ext-card">' +
          '<div class="card-head"><div><div class="eyebrow">Дополнения</div><h2 class="card-title">Расширения</h2>' +
            '<p class="card-desc">Необязательные расширения (например, Swipe-KeyPad) лежат в папке <code>extensions</code> и включаются здесь. Основная программа работает и без них; если папку удалить или расширение остановится, ввод вернётся к основной программе.</p></div></div>' +
          '<div id="sys-ext-body">' + systemExtensionsHtml() + '</div>' +
        '</div>' +

        '<div class="card sys-card sys-span2 stt-card" id="sys-stt-card">' +
          '<div class="card-head"><div><div class="eyebrow">Голосовой оператор</div><h2 class="card-title">Jarvis: диктовка и команды</h2>' +
            '<p class="card-desc">Режим, язык и разрешения для STT 0.2.6. Команды начинаются со слова «Jarvis» (или «Джарвис»); в режиме «Авто» обычная речь без кодового слова остаётся диктовкой.</p></div></div>' +
          '<div id="sys-stt-body">' + sttCardHtml() + '</div>' +
        '</div>' +

        '<div class="card sys-card sys-span2 swipe-card" id="sys-swipe-card">' +
          '<div class="card-head"><div><div class="eyebrow">Клавиатура геймпада</div><h2 class="card-title">Swipe-KeyPad: настройки</h2>' +
            '<p class="card-desc">Прозрачность оверлея, язык подсказок, автозаглавные буквы и быстрые ответы. Изменения применяются сразу и перезапускают включённое расширение.</p></div></div>' +
          '<div id="sys-swipe-body">' + swipeCardHtml() + '</div>' +
        '</div>' +

        '<div class="card sys-card sys-span2 upd-card" id="sys-updates-card">' +
          '<div class="card-head"><div><div class="eyebrow">Обновления</div><h2 class="card-title">Программа, модули и драйвер</h2>' +
            '<p class="card-desc">Модульные обновления из GitHub Releases: основная программа, расширения (например, Swipe-KeyPad и голосовой ввод) и драйвер HID для мыши. Для каждого модуля показаны установленная и новая версии, список изменений и кнопка установки.</p></div></div>' +
          '<div id="sys-updates-body">' + updatesBodyHtml('advanced') + '</div>' +
        '</div>' +
      '</div>';
    syncRanges(host);
    layoutSystemTabs(host);
    applyClockPalette();
    updateClock(true);
    applySteamWallpaperDom();
    updateEnergyDom();
    updateGameHapticsDom();
    refreshBatteryDom();
    updateLicenseDom();
    refreshLocatorDom();
    loadSttConfig(false);
    refreshSttDom(true);
    loadSwipeConfig(false);
    refreshSwipeDom(true);
  }

  const SYSTEM_TABS = [
    { id: 'input', label: 'Ввод' },
    { id: 'gamepad', label: 'Устройство' },
    { id: 'gyro', label: 'Гироскоп' },
    { id: 'look', label: 'Оформление' },
    { id: 'extensions', label: 'Расширения' },
    { id: 'updates', label: 'Обновления' },
    { id: 'system', label: 'Системные' },
  ];

  function layoutSystemTabs(host) {
    const grid = host.querySelector('.sys-grid'); if (!grid) return;
    const take = function (id) { return grid.querySelector('#' + id); };
    const nav = document.createElement('div');
    nav.className = 'screen-subnav sys-tabs';
    nav.setAttribute('role', 'tablist');
    nav.setAttribute('aria-label', 'Разделы системы');
    nav.innerHTML = SYSTEM_TABS.map(function (t) {
      return '<button type="button" class="sys-tab" id="sys-tab-' + t.id + '" data-sys-tab="' + t.id + '" role="tab" aria-controls="sys-panel-' + t.id + '" aria-selected="false">' + t.label + '</button>';
    }).join('');
    nav.addEventListener('keydown', function (ev) {
      const key = ev.key;
      if (key !== 'ArrowRight' && key !== 'ArrowLeft' && key !== 'Home' && key !== 'End') return;
      const btns = $$('.sys-tab', nav);
      if (!btns.length) return;
      let idx = btns.findIndex(function (b) { return b.classList.contains('is-active'); });
      if (idx < 0) idx = 0;
      if (key === 'Home') idx = 0;
      else if (key === 'End') idx = btns.length - 1;
      else if (key === 'ArrowRight') idx = (idx + 1) % btns.length;
      else idx = (idx - 1 + btns.length) % btns.length;
      ev.preventDefault();
      setSysTab(btns[idx].dataset.sysTab, true);
    });
    const panels = {};
    SYSTEM_TABS.forEach(function (t) {
      const p = document.createElement('div');
      p.className = 'sys-panel';
      p.id = 'sys-panel-' + t.id;
      p.dataset.sysPanel = t.id;
      p.setAttribute('role', 'tabpanel');
      p.setAttribute('aria-labelledby', 'sys-tab-' + t.id);
      panels[t.id] = p;
    });
    const move = function (panel, id) {
      const el = take(id);
      if (el) panels[panel].appendChild(el);
    };
    // Ввод: включение, выбор профиля, стик, BT/жесты; драйвер и безопасность — в сворачиваемой карточке.
    const inputCard = take('sys-input-card');
    if (inputCard) { inputCard.classList.add('sys-span2'); panels.input.appendChild(inputCard); }
    const drvFold = document.createElement('details');
    drvFold.className = 'card sys-card sys-span2 sys-fold driver-fold';
    drvFold.id = 'sys-driver-fold';
    drvFold.open = !!state.driverFoldOpen;
    drvFold.addEventListener('toggle', function () { state.driverFoldOpen = drvFold.open; });
    drvFold.innerHTML = '<summary><span class="sys-fold-title">Драйвер мыши и безопасность</span>' +
      '<span class="sys-fold-hint" id="sys-driver-fold-hint">Необязательный HID-драйвер, политика при античите, UIPI и ограничения метода.</span></summary>' +
      '<div class="sys-fold-body" id="sys-driver-fold-body"></div>';
    const drvCard = take('sys-driver-card');
    const drvBody = take('sys-driver-body');
    if (drvBody) drvFold.querySelector('#sys-driver-fold-body').appendChild(drvBody);
    if (drvCard) drvCard.remove();
    const secCard = take('sys-security-card');
    if (secCard) {
      secCard.classList.remove('card', 'sys-card', 'sys-span2');
      secCard.classList.add('sys-nested-block');
      drvFold.querySelector('#sys-driver-fold-body').appendChild(secCard);
    }
    panels.input.appendChild(drvFold);
    // Устройство: подключение, эффекты и Forza, энергосбережение, батарея.
    move('gamepad', 'sys-conn-card');
    move('gamepad', 'sys-feedback-card');
    const energy = document.createElement('div');
    energy.className = 'card sys-card sys-span2 energy-card';
    energy.id = 'sys-energy-card';
    energy.innerHTML = systemEnergyCardHtml();
    panels.gamepad.appendChild(energy);
    move('gamepad', 'sys-battery-card');
    move('gyro', 'sys-gyro-card');
    move('look', 'sys-look-card');
    move('extensions', 'sys-ext-card');
    move('extensions', 'sys-stt-card');
    move('extensions', 'sys-swipe-card');
    move('updates', 'sys-updates-card');
    // Задачи: файл настроек + автозапуск + память; DOOM внизу.
    // «О программе» и лицензия переехали в отдельный экран Credit (RC8).
    move('system', 'sys-file-card');
    move('system', 'sys-autostart-card');
    move('system', 'sys-memory-card');
    move('system', 'sys-doom-card');
    Object.keys(panels).forEach(function (k) { grid.appendChild(panels[k]); });
    grid.parentNode.insertBefore(nav, grid);
    setSysTab(state.sysTab || 'input');
  }

  function setSysTab(tab, focusTab) {
    if (!SYSTEM_TABS.some(function (t) { return t.id === tab; })) tab = 'input';
    state.sysTab = tab;
    $$('.sys-tabs [data-sys-tab]').forEach(function (btn) {
      const on = btn.dataset.sysTab === tab;
      btn.classList.toggle('is-active', on);
      btn.setAttribute('aria-selected', on ? 'true' : 'false');
      btn.tabIndex = on ? 0 : -1;
      if (on && focusTab) { try { btn.focus(); } catch (_) { /* ignore */ } }
    });
    $$('#screen-system .sys-panel').forEach(function (p) {
      p.hidden = p.dataset.sysPanel !== tab;
    });
    applyClockPalette();
    renderBanners();
  }

  function updateSystemDynamicDom() {
    const conn = $('#sys-conn-body'); if (conn) conn.innerHTML = systemConnectionHtml();
    const sec = $('#sys-sec-status'); if (sec) sec.innerHTML = securityStatusHtml();
    refreshExtensionsDom(false);
    refreshSttDom();
    refreshSwipeDom();
    refreshDriverCard();
    refreshFeedbackCard();
    refreshGyroCard();
    refreshUpdatesDom(false);
    updateEnergyDom();
    updateGameHapticsDom();
    const doomBody = $('#sys-doom-body'); if (doomBody) doomBody.innerHTML = systemDoomBodyHtml();
    const dc = $('#sys-doom-controls');
    if (dc) {
      const sig = JSON.stringify(doomCfg());
      if (dc.dataset.sig !== sig) {
        dc.dataset.sig = sig;
        dc.innerHTML = systemDoomControlsHtml();
        syncRanges(dc);
      }
    }
    const en = $('#sys-enabled');
    if (en) { en.checked = !isPaused(); en.disabled = !!state.enabledBusy; }
    const hint = $('#sys-enabled-hint'); if (hint) hint.textContent = enabledHintText();
    const u = $('#sys-uipi'); if (u) u.outerHTML = uipiHtml();
    const appNow = (state.config && state.config.app) || {};
    $$('#screen-system [data-app-effects]').forEach(function (b) {
      const on = b.dataset.appEffects === (appNow.ui_effects || 'auto');
      b.classList.toggle('is-active', on);
      b.setAttribute('aria-pressed', on ? 'true' : 'false');
    });
    const etSel = $('#screen-system [data-app-select="ui_effect_theme"]');
    if (etSel) etSel.value = normalizeEffectTheme(appNow.ui_effect_theme);
    const cpSel = $('#screen-system [data-app-select="clock_palette"]');
    if (cpSel) cpSel.value = normalizeClockPalette(appNow.clock_palette);
    applyClockPalette();
    const steamCb = $('#screen-system [data-app-toggle="ui_steam_wallpaper"]');
    if (steamCb) steamCb.checked = !!appNow.ui_steam_wallpaper;
    updateEffectsNotes();
    syncWallpaperVisualSettings();
    updateSteamWallpaperNote();
  }

  async function copyCurrentPath() {
    const path = state.save && state.save.path;
    if (!path) return;
    const ok = await copyText(path);
    makeToast(ok ? 'Путь к файлу настроек скопирован' : 'Не удалось скопировать путь — выделите его вручную', ok ? 'success' : 'error', 2800);
  }

  async function setEnabled(enabled) {
    if (state.enabledBusy || state.sessionExpired) return;
    state.enabledBusy = true;
    updatePauseButton();
    updateSystemDynamicDom();
    if (state.screen === 'simple') updateSimpleDom();
    try {
      await api('/api/enabled', { method: 'POST', body: { enabled: !!enabled } });
      await loadBootstrap({ refresh: true });
      makeToast(enabled ? 'Ввод включён' : 'Ввод поставлен на паузу', enabled ? 'success' : 'info', 2400);
    } catch (err) {
      if (!err.unauthorized) makeToast('Не удалось переключить ввод: ' + err.message, 'error', 6000);
    }
    state.enabledBusy = false;
    updatePauseButton();
    updateSystemDynamicDom();
    if (state.screen === 'simple') updateSimpleDom();
  }

  async function setAutostart(enabled, tray) {
    if (state.autostartBusy || state.sessionExpired) return;
    state.autostartBusy = true;
    if (state.screen === 'system') renderSystemScreen();
    try {
      const resp = await api('/api/autostart', { method: 'POST', body: { enabled: !!enabled, tray: !!tray } });
      if (resp && resp.ok === false) throw new Error(resp.error || 'не удалось изменить реестр');
      if (resp && resp.autostart) state.autostart = Object.assign({ enabled: false, tray: true, command: '' }, resp.autostart);
      const au = state.autostart;
      makeToast(au.enabled
        ? (au.tray ? 'Автозапуск включён: при входе в Windows — сразу в трей' : 'Автозапуск включён (при входе откроется браузер)')
        : 'Автозапуск выключен', 'success', 3200);
    } catch (err) {
      if (!err.unauthorized) makeToast('Не удалось изменить автозапуск: ' + err.message, 'error', 6500);
      try { await loadBootstrap({ refresh: true }); } catch (_) { /* ignore */ }
    }
    state.autostartBusy = false;
    if (state.screen === 'system') renderSystemScreen();
  }

  async function browseConfigPath() {
    if (state.browseBusy || state.relocateBusy || state.sessionExpired) return;
    state.browseBusy = true;
    state.relocateError = '';
    state.relocateConfirm = false;
    renderSystemScreen();
    try {
      const resp = await api('/api/config/browse', { method: 'POST' });
      if (resp.path) {
        state.relocatePath = resp.path;
        const inp = $('#sys-relocate-input'); if (inp) inp.value = resp.path;
      }
    } catch (err) {
      if (!err.unauthorized) state.relocateError = err.message || 'Не удалось открыть диалог выбора папки';
    }
    state.browseBusy = false;
    if (state.screen === 'system') renderSystemScreen();
  }

  async function relocateConfig() {
    if (state.relocateBusy || state.browseBusy || state.sessionExpired) return;
    const path = String(state.relocatePath || '').trim();
    if (!path) {
      state.relocateError = 'Укажите путь к папке для файла настроек';
      state.relocateConfirm = false;
      renderSystemScreen();
      return;
    }
    state.relocateBusy = true;
    state.relocateError = '';
    state.relocateConfirm = false;
    renderSystemScreen();
    try {
      const resp = await api('/api/config/relocate', { method: 'POST', body: { path: path } });
      clearTimeout(state.saveTimer); state.saveTimer = null;
      if (resp.config) adoptExternalConfig(resp.config, resp.save || {});
      else if (resp.save) { state.save = mergeSave(state.save, resp.save); updateHeader(); }
      state.relocatePath = (state.save && state.save.path) || path;
      state.relocateError = '';
      makeToast('Настройки перенесены: ' + state.relocatePath, 'success', 4500);
      try { await loadBootstrap({ refresh: true }); } catch (err) { if (!err.unauthorized) { /* keep local */ } }
    } catch (err) {
      if (!err.unauthorized) {
        state.relocateError = err.message || 'Не удалось перенести настройки';
        makeToast('Перенос не выполнен: ' + state.relocateError, 'error', 6000);
      }
    }
    state.relocateBusy = false;
    if (state.screen === 'system') renderSystemScreen();
  }

  async function trimMemory() {
    if (state.trimBusy || state.sessionExpired) return;
    state.trimBusy = true;
    renderSystemScreen();
    try {
      const resp = await api('/api/trim', { method: 'POST' });
      state.memory = resp.memory || null;
      state.memoryAt = clockNow();
      makeToast('Память освобождена', 'success', 2600);
    } catch (err) {
      if (!err.unauthorized) makeToast('Не удалось выгрузить UI из памяти: ' + err.message, 'error', 6000);
    }
    state.trimBusy = false;
    if (state.screen === 'system') renderSystemScreen();
  }

  function onSystemClick(e) {
    const tabBtn = e.target.closest('[data-sys-tab]');
    if (tabBtn) { setSysTab(tabBtn.dataset.sysTab, true); return; }
    const licenseBtn = e.target.closest('[data-ext-license-install]');
    if (licenseBtn) { if (!licenseBtn.disabled) installExtensionLicense(licenseBtn.dataset.extLicenseInstall); return; }
    if (handleFindGamepadClick(e)) return;
    if (e.target.closest('[data-stt-shell-confirm]')) {
      state.sttShellConfirm = false;
      saveSttPatch({ shell_enabled: true });
      return;
    }
    if (e.target.closest('[data-stt-shell-cancel]')) {
      state.sttShellConfirm = false;
      refreshSttDom(true);
      return;
    }
    const sttModeBtn = e.target.closest('[data-stt-mode]');
    if (sttModeBtn) { if (!state.sttBusy) saveSttPatch({ voice_mode: sttModeBtn.dataset.sttMode }); return; }
    const sttLangBtn = e.target.closest('[data-stt-lang]');
    if (sttLangBtn) { if (!state.sttBusy) saveSttPatch({ language: sttLangBtn.dataset.sttLang }); return; }
    const sttRecordBtn = e.target.closest('[data-stt-record]');
    if (sttRecordBtn) { if (!state.sttBusy) saveSttPatch({ toggle: sttRecordBtn.dataset.sttRecord === 'toggle' }); return; }
    const sttMaxBtn = e.target.closest('[data-stt-max]');
    if (sttMaxBtn) { if (!state.sttBusy) saveSttPatch({ max_record_secs: parseInt(sttMaxBtn.dataset.sttMax, 10) || 60 }); return; }
    const swipeLangBtn = e.target.closest('[data-swipe-lang]');
    if (swipeLangBtn) { if (!state.swipeBusy) saveSwipePatch({ language: swipeLangBtn.dataset.swipeLang }); return; }
    if (e.target.closest('[data-swipe-save-replies]')) {
      if (state.swipeBusy) return;
      const inp = $('#swipe-quick-replies');
      const list = String(inp ? inp.value : '').split(/[,\n;]+/).map(function (x) { return x.trim(); }).filter(Boolean);
      saveSwipePatch({ quick_replies: list }, 'Быстрые ответы сохранены');
      return;
    }
    if (e.target.closest('[data-swipe-reset]')) {
      if (!state.swipeBusy) saveSwipePatch({ reset_adaptation: true }, 'Адаптация свайпов сброшена');
      return;
    }
    if (handleUpdateControlClick(e)) return;
    if (handleBatteryControlClick(e)) return;
    const acBtn = e.target.closest('[data-ac-action]');
    if (acBtn) {
      if (!state.config) return;
      const v = acBtn.dataset.acAction === 'sendinput' ? 'sendinput' : 'passive';
      const a = appCfgMut();
      if ((a.anticheat_action || 'passive') === v) return;
      a.anticheat_action = v;
      refreshDriverCard();
      scheduleSave();
      makeToast(v === 'passive' ? 'При античите: пауза ввода (как раньше)' : 'При античите: работа через SendInput, драйвер отключается', 'info', 3400);
      return;
    }
    const doomLayoutBtn = e.target.closest('[data-doom-layout]');
    if (doomLayoutBtn) {
      if (!state.config) return;
      const d = doomMut();
      const name = doomLayoutBtn.dataset.doomLayout;
      if (name === 'classic') {
        d.layout = 'classic';
        d.bindings = doomLayoutBindings('classic');
        refreshDoomControlsDom();
        scheduleSave();
      }
      return;
    }
    if (e.target.closest('[data-doom-reset-layout]')) {
      if (!state.config) return;
      const d = doomMut();
      d.layout = 'classic';
      d.bindings = doomLayoutBindings('classic');
      refreshDoomControlsDom();
      scheduleSave();
      return;
    }
    const variantBtn = e.target.closest('[data-shell-variant]');
    if (variantBtn) {
      e.preventDefault();
      setUiVariant(variantBtn.dataset.shellVariant);
      return;
    }
    const effectsBtn = e.target.closest('[data-app-effects]');
    if (effectsBtn) {
      if (!state.config) return;
      if (!state.config.app) state.config.app = {};
      const v = effectsBtn.dataset.appEffects;
      state.config.app.ui_effects = (v === 'on' || v === 'off') ? v : 'auto';
      $$('#screen-system [data-app-effects]').forEach(function (b) {
        const on = b.dataset.appEffects === state.config.app.ui_effects;
        b.classList.toggle('is-active', on);
        b.setAttribute('aria-pressed', on ? 'true' : 'false');
      });
      applyTheme();
      scheduleSave();
      return;
    }
    const btn = e.target.closest('[data-sys]');
    if (!btn) return;
    const act = btn.dataset.sys;
    if (act === 'copy-path') copyCurrentPath();
    else if (act === 'default-path') {
      const def = state.save && state.save.default_path;
      if (!def) return;
      state.relocatePath = def;
      state.relocateError = '';
      state.relocateConfirm = false;
      renderSystemScreen();
      const inp = $('#sys-relocate-input'); if (inp) { try { inp.focus(); inp.setSelectionRange(def.length, def.length); } catch (_) {} }
    } else if (act === 'browse') browseConfigPath();
    else if (act === 'relocate') {
      const cur = String(state.relocatePath || '').trim();
      const pathNow = String((state.save && state.save.path) || '').trim();
      if (!cur) { state.relocateError = 'Укажите путь к папке для файла настроек'; renderSystemScreen(); return; }
      if (cur.toLowerCase() === pathNow.toLowerCase()) { state.relocateError = 'Этот путь уже используется'; state.relocateConfirm = false; renderSystemScreen(); return; }
      state.relocateError = '';
      state.relocateConfirm = true;
      renderSystemScreen();
      const c = $('#screen-system [data-sys="relocate-confirm"]'); if (c) { try { c.focus(); } catch (_) {} }
    } else if (act === 'relocate-confirm') relocateConfig();
    else if (act === 'relocate-cancel') { state.relocateConfirm = false; renderSystemScreen(); }
    else if (act === 'trim') trimMemory();
  }

  function onSystemInput(e) {
    const el = e.target;
    if (el && el.matches && el.matches('[data-swipe-range="opacity"]')) {
      const v = clampInt(parseInt(el.value, 10) || 65, 10, 100);
      const out = $('#swipe-opacity-out'); if (out) out.textContent = v + '%';
      return;
    }
    if (el && el.matches && el.matches('[data-gyro-range]')) {
      handleGyroInput(el);
      return;
    }
    if (el && el.matches && el.matches('[data-doom-range="mouse_sensitivity"]')) {
      if (!state.config) return;
      const d = doomMut();
      const v = clamp(parseFloat(el.value), 0.25, 3);
      d.mouse_sensitivity = Math.round(v * 100) / 100;
      const out = $('#screen-system [data-doom-out="mouse_sensitivity"]');
      if (out) out.textContent = d.mouse_sensitivity.toFixed(2) + '×';
      const dc = $('#sys-doom-controls'); if (dc) dc.dataset.sig = JSON.stringify(doomCfg());
      scheduleSave();
      return;
    }
    if (el && el.matches && el.matches('[data-sys="relocate-input"]')) {
      state.relocatePath = el.value;
      if (state.relocateError) {
        state.relocateError = '';
        const err = $('#sys-reloc-error'); if (err) { err.hidden = true; err.textContent = ''; }
      }
      if (state.relocateConfirm) {
        state.relocateConfirm = false;
        const box = $('#sys-reloc-confirm'); if (box && box.parentNode) box.parentNode.removeChild(box);
      }
    }
  }

  function onSystemChange(e) {
    const el = e.target;
    if (!el || !el.matches) return;
    if (el.matches('[data-ext-token-file]')) { readExtTokenFile(el.dataset.extTokenFile, el.files && el.files[0]); return; }
    if (el.matches('[data-ext-sig-file]')) { readExtSigFile(el.dataset.extSigFile, el.files && el.files[0]); return; }
    if (el.id === 'sys-enabled') { setEnabled(!!el.checked); return; }
    if (el.id === 'sys-mouse-driver') {
      if (!state.config) return;
      const a = appCfgMut();
      a.mouse_driver = !!el.checked;
      refreshDriverCard();
      scheduleSave();
      return;
    }
    if (el.id === 'sys-legacy-gamepad') {
      if (!state.config) return;
      const a = appCfgMut();
      a.legacy_gamepad = !!el.checked;
      refreshDriverCard();
      scheduleSave();
      return;
    }
    if (el.id === 'sys-legacy-gamepad-emulation') {
      if (!state.config) return;
      const a = appCfgMut();
      a.legacy_gamepad_emulation = el.value === 'generic' ? 'generic' : 'rumblepad2';
      refreshDriverCard();
      scheduleSave();
      return;
    }
    if (el.matches && el.matches('[data-ext-toggle]')) {
      toggleExtension(el.dataset.extToggle, !!el.checked);
      return;
    }
    if (el.id === 'sys-autostart' || el.id === 'sys-tray-start') {
      const a0 = Object.assign({ enabled: false, tray: true }, state.autostart || {});
      const enabled = el.id === 'sys-autostart' ? !!el.checked : !!a0.enabled;
      const tray = el.id === 'sys-tray-start' ? !!el.checked : a0.tray !== false;
      setAutostart(enabled, tray);
      return;
    }
    if (!state.config) return;
    if (el.matches('[data-ext-toggle]')) {
      toggleExtension(el.dataset.extToggle, !!el.checked);
      return;
    }
    if (el.matches('[data-doom-toggle]')) {
      const d = doomMut();
      d[el.dataset.doomToggle] = !!el.checked;
      refreshDoomControlsDom();
      scheduleSave();
      return;
    }
    if (el.matches('[data-doom-bind]')) {
      const d = doomMut();
      const control = el.dataset.doomBind;
      const merged = doomBindingsFor(d);
      merged[control] = el.value;
      d.bindings = merged;
      d.layout = 'custom';
      refreshDoomControlsDom();
      scheduleSave();
      return;
    }
    if (el.matches && el.matches('[data-swipe-range="opacity"]')) {
      const v = clampInt(parseInt(el.value, 10) || 65, 10, 100);
      if (state.swipeCfg) state.swipeCfg.opacity = v;
      if (!state.swipeBusy) saveSwipePatch({ opacity: v }, 'Прозрачность оверлея сохранена');
      return;
    }
    if (el.matches && el.matches('[data-swipe-toggle]')) {
      const patch = {};
      patch[el.dataset.swipeToggle] = !!el.checked;
      saveSwipePatch(patch);
      return;
    }
    if (el.matches('[data-doom-range="mouse_sensitivity"]')) {
      const d = doomMut();
      d.mouse_sensitivity = Math.round(clamp(parseFloat(el.value), 0.25, 3) * 100) / 100;
      const out = $('#screen-system [data-doom-out="mouse_sensitivity"]');
      if (out) out.textContent = d.mouse_sensitivity.toFixed(2) + '×';
      const dc = $('#sys-doom-controls'); if (dc) dc.dataset.sig = JSON.stringify(doomCfg());
      scheduleSave();
      return;
    }
    if (el.matches('[data-stt-toggle]')) {
      // Enabling arbitrary PowerShell/cmd phrases requires an explicit
      // confirmation step; the toggle is only saved after the user agrees.
      if (el.dataset.sttToggle === 'shell_enabled' && el.checked && !(state.sttCfg && state.sttCfg.shell_enabled)) {
        state.sttShellConfirm = true;
        refreshSttDom(true);
        return;
      }
      const patch = {};
      patch[el.dataset.sttToggle] = !!el.checked;
      saveSttPatch(patch);
      return;
    }
    if (el.matches('[data-game-hap-toggle]')) {
      const a = appCfgMut();
      if (!a.game_haptics || typeof a.game_haptics !== 'object') a.game_haptics = {};
      a.game_haptics[el.dataset.gameHapToggle] = !!el.checked;
      refreshFeedbackCard();
      scheduleSave();
      return;
    }
    if (el.matches('[data-game-hap-port]')) {
      const a = appCfgMut();
      if (!a.game_haptics || typeof a.game_haptics !== 'object') a.game_haptics = {};
      const v = clampInt(parseInt(el.value, 10) || 5300, 1024, 65535);
      a.game_haptics.port = v;
      el.value = String(v);
      refreshFeedbackCard();
      scheduleSave();
      return;
    }
    if (handleGyroChange(el)) return;
    if (el.matches('[data-app-select="music_volume"]')) {
      const a = appCfgMut();
      a.music_volume = clampInt(parseInt(el.value, 10) || 0, 0, 100);
      scheduleSave();
      return;
    }
    if (el.matches('[data-app-select="music_layer_gain"]')) {
      const a = appCfgMut();
      const v = parseFloat(el.value);
      a.music_layer_gain = Number.isFinite(v) ? Math.max(0, Math.min(1, v)) : 0.75;
      scheduleSave();
      return;
    }
    if (el.matches('[data-app-select]')) {
      if (!state.config.app) state.config.app = {};
      state.config.app[el.dataset.appSelect] = el.value;
      if (el.dataset.appSelect === 'ui_effect_theme') {
        state.config.app.ui_effect_theme = normalizeEffectTheme(el.value);
        el.value = state.config.app.ui_effect_theme;
        applyTheme();
        scheduleSave();
        return;
      }
      if (el.dataset.appSelect === 'clock_palette') {
        setClockPaletteValue(el.value);
        return;
      }
      if (el.dataset.appSelect === 'mouse_stick') {
        const echo = $('#sys-stick-echo');
        if (echo) echo.textContent = stickEchoText(el.value === 'right' ? 'right' : 'left');
        updateStickRoles();
        updateGamepadHeader();
      }
      if (el.dataset.appSelect === 'gamepad_feedback') refreshFeedbackCard();
      scheduleSave();
      return;
    }
    if (el.matches('[data-app-toggle]')) {
      if (!state.config.app) state.config.app = {};
      state.config.app[el.dataset.appToggle] = !!el.checked;
      scheduleSave();
      if (el.dataset.appToggle === 'auto_update' || el.dataset.appToggle === 'hide_pin_from_capture' || el.dataset.appToggle === 'update_pin_required') refreshUpdatesDom(true);
      if (el.dataset.appToggle === 'energy_saver') updateEnergyDom();
      if (el.dataset.appToggle === 'ui_steam_wallpaper') {
        if (el.checked) state.config.app.ui_custom_wallpaper = false;
        applySteamWallpaperDom();
        refreshSteamWallpaper(false);
      }
    }
  }

  /* ====================================================================== *
   *  LOGS SCREEN
   * ====================================================================== */
  function stopLogPolling() {
    if (state.logsTimer) { clearInterval(state.logsTimer); state.logsTimer = null; }
  }
  function manageLogPolling() {
    const need = state.screen === 'logs' && state.booted && !state.sessionExpired && document.visibilityState === 'visible';
    if (need && !state.logsTimer) state.logsTimer = setInterval(function () { fetchLogs(false); }, LOGS_POLL_MS);
    if (!need && state.logsTimer) stopLogPolling();
  }
  async function fetchLogs(manual) {
    if (state.sessionExpired || !state.booted || state.screen !== 'logs') return;
    const prevErr = state.logsError;
    try {
      const data = await api('/api/logs');
      state.logsError = null;
      const logs = Array.isArray(data.logs) ? data.logs : [];
      const sig = JSON.stringify(logs);
      if (manual || sig !== state._logsSig || prevErr) {
        state._logsSig = sig;
        state.logs = logs;
        if (state.screen === 'logs') renderLogs();
      }
    } catch (err) {
      if (err.unauthorized) return;
      const msg = err.message || 'нет связи с сервисом';
      if (state.logsError !== msg) {
        state.logsError = msg;
        if (state.screen === 'logs') renderLogs();
      }
    }
  }
  function renderLogs() {
    const body = $('#logs-body'), status = $('#logs-status');
    if (!body) return;
    const all = Array.isArray(state.logs) ? state.logs : [];
    const important = function (l) { return l && (l.level === 'warn' || l.level === 'error'); };
    const list = state.logFilter === 'important' ? all.filter(important) : all;
    $$('[data-log-filter]').forEach(function (b) {
      const on = b.dataset.logFilter === state.logFilter;
      b.classList.toggle('is-active', on);
      b.setAttribute('aria-pressed', on ? 'true' : 'false');
    });
    const lvlSel = $('#logs-log-level');
    if (lvlSel) {
      const curLvl = (state.config && state.config.app && state.config.app.log_level) || 'info';
      if (lvlSel.value !== curLvl) lvlSel.value = curLvl;
    }
    if (status) {
      status.classList.toggle('is-error', !!state.logsError);
      if (state.logsError) status.textContent = 'Не удалось обновить журнал: ' + state.logsError + '. Повторяем каждые 2 секунды.';
      else if (!all.length) status.textContent = 'Журнал пуст — сервис ещё не записал событий.';
      else status.textContent = 'Записей: ' + all.length + (state.logFilter === 'important' ? ' · показано ' + list.length : '') + ' · новые сверху · обновление каждые 2 с';
    }
    if (!list.length) {
      body.innerHTML = '<div class="log-empty">' + (all.length ? 'Среди записей нет предупреждений и ошибок.' : 'Здесь появятся события сервиса: переключение профилей, режимы, ошибки сохранения и античит.') + '</div>';
      return;
    }
    const rows = list.slice().reverse().map(function (l) {
      const lv = l && l.level === 'error' ? 'error' : (l && l.level === 'warn' ? 'warn' : 'info');
      const lvLabel = lv === 'error' ? 'ошибка' : lv === 'warn' ? 'предупр.' : 'инфо';
      return '<tr class="log-row-' + lv + '"><td><span class="log-time">' + esc((l && l.time) || '—') + '</span></td>' +
        '<td><span class="log-level log-level-' + lv + '">' + lvLabel + '</span></td>' +
        '<td><span class="log-msg">' + esc((l && l.message) || '') + '</span></td></tr>';
    }).join('');
    body.innerHTML = '<div class="log-scroll"><table class="log-table"><thead><tr><th scope="col">Время</th><th scope="col">Уровень</th><th scope="col">Событие</th></tr></thead><tbody>' + rows + '</tbody></table></div>';
  }

  /* ====================================================================== *
   *  Token, boot, auth overlays
   * ====================================================================== */
  function readTokenFromHash() {
    const hash = location.hash || '';
    if (!hash || hash.length < 2) return '';
    let token = '';
    let goTo = '';
    const raw = hash.slice(1);
    raw.split('&').forEach(function (part) {
      const eq = part.indexOf('=');
      if (eq <= 0) return;
      const k = part.slice(0, eq);
      const v = part.slice(eq + 1);
      if (k === 't' && !token) {
        try { token = decodeURIComponent(v); } catch (_) { token = v; }
      } else if (k === 'go' && !goTo) {
        let d = v;
        try { d = decodeURIComponent(v); } catch (_) { /* raw */ }
        goTo = String(d || '').replace(/[^A-Za-z0-9_-]/g, '').slice(0, 24);
      }
    });
    if (token) {
      try { sessionStorage.setItem(TOKEN_KEY, token); } catch (_) { /* ignore */ }
    }
    if (goTo) state.deepLink = goTo;
    if (token || goTo) {
      try { history.replaceState(null, '', location.pathname + location.search); } catch (_) { /* ignore */ }
    }
    return token;
  }
  function getStoredToken() {
    try { return sessionStorage.getItem(TOKEN_KEY) || ''; } catch (_) { return ''; }
  }
  function showAuthOverlay() {
    const ov = $('#auth-overlay'); if (ov) ov.hidden = false;
    hideBootOverlay();
  }
  function showBootOverlay(mode, message) {
    const ov = $('#boot-overlay'), card = $('#boot-card');
    if (!ov) return;
    ov.hidden = false;
    if (card) card.classList.toggle('is-error', mode === 'error');
    const title = $('#boot-title'), text = $('#boot-text'), retry = $('#boot-retry');
    if (mode === 'error') {
      const msg = String(message || 'Не удалось подключиться к DualSense Mouse').replace(/\s*[.!?…]+\s*$/, '');
      setText(title, 'Сервис недоступен');
      setText(text, msg + '. Убедитесь, что приложение запущено в трее, и повторите попытку.');
      if (retry) retry.hidden = false;
    } else {
      setText(title, 'Подключение к сервису…');
      setText(text, 'Загружаем настройки и состояние геймпада.');
      if (retry) retry.hidden = true;
    }
  }
  function hideBootOverlay() {
    const ov = $('#boot-overlay'); if (ov) ov.hidden = true;
  }

  function focusUpdatesCard() {
    setTimeout(function () {
      const sel = uiMode() === 'simple' ? '#simple-updates-card' : '#sys-updates-card';
      const el = document.querySelector(sel);
      if (!el) return;
      try { el.scrollIntoView({ behavior: prefersReducedMotion() ? 'auto' : 'smooth', block: 'start' }); }
      catch (_) { try { el.scrollIntoView(); } catch (__) { /* ignore */ } }
    }, 80);
  }
  function openUpdatesSection() {
    if (!state.booted || !state.config) { state.deepLink = 'updates'; return; }
    if (uiMode() === 'simple') {
      if (state.screen !== 'simple') go('simple', { keepScroll: true });
      else renderSimpleScreen();
      focusUpdatesCard();
    } else {
      state.sysTab = 'updates';
      go('system');
      focusUpdatesCard();
    }
    renderBanners();
  }

  async function bootLoad(initial) {
    try {
      const data = await api('/api/bootstrap');
      applyBootstrap(data, { initial: !!initial });
      if (initial) {
        const link = state.deepLink;
        state.deepLink = '';
        if (link === 'updates') openUpdatesSection();
        else go(uiVariant() === 'playstation' && state.screen === 'gamepad' ? 'simple' : state.screen, { initial: true, keepScroll: true });
        startLiveLoop();
        startOnboardingProbe();
        if (onboardingProbeNeedsCover()) {
          // Keep a neutral "checking" screen for the ~0.9 s probe so the main
          // UI does not flash before the first-run onboarding decides.
          showBootOverlay('loading');
          setText($('#boot-title'), 'Проверяем геймпад…');
          setText($('#boot-text'), 'Смотрим, подключён ли геймпад (DualSense, DualShock 4 или Xbox Wireless Controller) по USB или Bluetooth.');
        } else {
          hideBootOverlay();
          startShellBootIfNeeded();
        }
      } else {
        hideBootOverlay();
      }
      return true;
    } catch (err) {
      if (err.unauthorized) return false;
      if (initial) {
        state.bootError = err.message || 'Сервис недоступен';
        showBootOverlay('error', state.bootError);
      }
      return false;
    }
  }

  async function init() {
    wireStaticEvents();
    mergeCatalog(null);
    initThemeEarly();
    const hashToken = readTokenFromHash();
    state.token = hashToken || getStoredToken();
    window.addEventListener('hashchange', function () {
      const nextToken = readTokenFromHash();
      if (nextToken) state.token = nextToken;
      if (!state.token) return;
      const link = state.deepLink;
      if (!link) return;
      state.deepLink = '';
      if (link === 'updates') openUpdatesSection();
    });
    if (!state.token) { showAuthOverlay(); return; }
    try {
      const hv = localStorage.getItem('dsm-ui-variant');
      if (document.body && !document.body.getAttribute('data-ui-variant')) {
        document.body.setAttribute('data-ui-variant', hv === 'playstation' ? 'playstation' : 'classic');
      }
    } catch (_) { /* ignore */ }
    startFocusHeartbeat();
    showBootOverlay('loading');
    await bootLoad(true);
  }

  /* ====================================================================== *
   *  Static event wiring
   * ====================================================================== */
  function wireStaticEvents() {
    // Navigation
    const nav = $('#nav');
    if (nav) nav.addEventListener('click', function (e) {
      const b = e.target.closest('[data-nav]');
      if (b) go(b.dataset.nav);
    });
    // About / Credit: open from the simple screen hint and retry the bundled
    // docs request if it failed.
    document.addEventListener('click', function (e) {
      if (!e.target || !e.target.closest) return;
      if (e.target.closest('[data-open-about]')) { go('about'); return; }
      if (e.target.closest('[data-about-retry]')) { loadAbout(true); }
    });
    // Global day/night switch in the sticky header (available on every screen).
    const hdrThemeSeg = $('#hdr-theme-seg');
    if (hdrThemeSeg) hdrThemeSeg.addEventListener('click', function (e) {
      const b = e.target.closest('[data-hdr-theme]');
      if (!b || !state.config) return;
      const a = appCfgMut();
      const mode = b.dataset.hdrTheme;
      const next = (mode === 'light' || mode === 'dark') ? mode : 'auto';
      if ((a.ui_theme || 'auto') === next) return;
      a.ui_theme = next;
      applyTheme();
      scheduleSave();
      const resolved = document.documentElement.dataset.theme;
      setText($('#theme-live'), next === 'auto'
        ? ('Тема: авто, как в системе — сейчас ' + (resolved === 'light' ? 'светлая' : 'тёмная'))
        : (next === 'light' ? 'Тема: светлая (день)' : 'Тема: тёмная (ночь)'));
    });

    // Simple / Advanced mode switch + simple screen
    const modeSwitch = $('#ui-mode-switch');
    if (modeSwitch) modeSwitch.addEventListener('click', function (e) {
      const b = e.target.closest('[data-ui-mode]');
      if (b) switchUiMode(b.dataset.uiMode);
    });
    // RU / EN interface language switch (i18n.js runtime dictionary)
    const langSeg = $('#hdr-lang-seg');
    if (langSeg) langSeg.addEventListener('click', function (e) {
      const b = e.target.closest('[data-lang]');
      if (!b || !state.config) return;
      const next = b.dataset.lang === 'en' ? 'en' : 'ru';
      const a = appCfgMut();
      if ((a.ui_lang || 'ru') === next) return;
      a.ui_lang = next;
      applyUiLang();
      updateHeader();
      scheduleSave();
    });
    const simpleHost = $('#screen-simple');
    if (simpleHost) {
      simpleHost.addEventListener('click', onSimpleClick);
      simpleHost.addEventListener('input', onSimpleInput);
      simpleHost.addEventListener('change', onSimpleChange);
    }
    const audioHost = $('#screen-audio');
    if (audioHost) {
      audioHost.addEventListener('click', onAudioClick);
      audioHost.addEventListener('change', onAudioChange);
      audioHost.addEventListener('input', onAudioInput);
    }
    // 0.2.11: custom wallpaper controls live in both Simple and Advanced cards.
    document.addEventListener('click', onCwpClick);
    document.addEventListener('change', onCwpChange);
    // 0.2.11 clock tuning (shared by the Home card and System -> Look):
    // Straight | Lean toggle, per-marker colour inputs, apply-to-all/reset.
    document.addEventListener('click', onClockControlClick);
    document.addEventListener('input', onClockColorInput);
    document.addEventListener('change', onClockColorInput);
    const backendChip = $('#hdr-backend');
    if (backendChip) backendChip.addEventListener('click', function () {
      if (uiMode() === 'simple') switchUiMode('advanced', { screen: 'system' });
      else go('system');
    });

    // Header
    const savePill = $('#save-pill');
    if (savePill) savePill.addEventListener('click', function () {
      const s = computeSaveState();
      if (s.kind === 'error') forceSave();
    });
    const pauseBtn = $('#btn-pause');
    if (pauseBtn) pauseBtn.addEventListener('click', function () { setEnabled(isPaused()); });
    const pathChip = $('#hdr-path');
    if (pathChip) pathChip.addEventListener('click', function () { copyCurrentPath(); });

    // Banners
    const banners = $('#banners');
    if (banners) banners.addEventListener('click', function (e) {
      const resume = e.target.closest('[data-banner-action="resume"]');
      if (resume) { setEnabled(true); return; }
      const updBanner = e.target.closest('[data-banner="update-available"]');
      if (updBanner) { openUpdatesSection(); }
    });

    // DOOM actions (global banner + «Система» card)
    const contentHost = $('#content');
    if (contentHost) contentHost.addEventListener('click', onDoomClick);
    // Retro splash can be dismissed early (click / Escape) without affecting
    // the server-side DOOM launch countdown.
    const splash = $('#retro-splash');
    if (splash) splash.addEventListener('click', function () {
      if (state._splashActive || !splash.hidden) {
        state._splashSkipped = true;
        hideRetroSplash();
      }
    });
    window.addEventListener('keydown', function (e) {
      if (e.key === 'Escape' && splash && !splash.hidden) {
        state._splashSkipped = true;
        hideRetroSplash();
      }
    });

    // Gamepad header
    const gpSel = $('#gp-profile-select');
    if (gpSel) gpSel.addEventListener('change', function () {
      if (gpSel.value) activateProfile(gpSel.value);
      else { state._gpSelSig = ''; updateGamepadHeader(); }
    });
    const gpAuto = $('#gp-auto-btn');
    if (gpAuto) gpAuto.addEventListener('click', function () { activateProfile(null); });

    // Pad mode logic + appearance (auto HID / neutral / DualSense / Xbox)
    const shapeSeg = $('#pad-shape-seg');
    if (shapeSeg) shapeSeg.addEventListener('click', function (e) {
      const b = e.target.closest('[data-pad-shape]');
      if (!b || state._padModeBusy) return;
      const val = b.dataset.padShape;
      if (val !== 'auto' && PAD_SHAPES.indexOf(val) < 0) return;
      setPadMode(val);
    });
    const padRemember = $('#pad-remember-toggle');
    if (padRemember) padRemember.addEventListener('change', function () {
      setPadMode(currentPadModeSelection(), !!padRemember.checked);
    });

    // Onboarding controls
    const obPrimary = $('#ob-primary');
    if (obPrimary) obPrimary.addEventListener('click', onObPrimaryClick);
    const obSecondary = $('#ob-secondary');
    if (obSecondary) obSecondary.addEventListener('click', onObSecondaryClick);
    const obThemeSeg = $('#ob-theme-seg');
    if (obThemeSeg) obThemeSeg.addEventListener('click', function (e) {
      const b = e.target.closest('[data-ob-theme]');
      if (!b || !state.config) return;
      const a = appCfgMut();
      const t = b.dataset.obTheme;
      a.ui_theme = (t === 'dark' || t === 'light') ? t : 'auto';
      applyTheme();
      renderOnboarding();
      scheduleSave();
    });
    window.addEventListener('keydown', function (e) {
      if (e.key === 'Escape' && ob.active && !state.keyCapture) {
        e.preventDefault();
        bypassOnboarding();
      }
    });

    // Pad zones + tags (click + keyboard)
    const padWrap = $('#pad-wrap');
    if (padWrap) {
      padWrap.addEventListener('click', function (e) {
        const z = e.target.closest('[data-source]');
        if (z && padWrap.contains(z)) selectSource(z.dataset.source);
      });
      padWrap.addEventListener('keydown', function (e) {
        if (e.key !== 'Enter' && e.key !== ' ' && e.key !== 'Spacebar') return;
        const z = e.target.closest ? e.target.closest('.pad-zone') : null;
        if (!z) return;
        e.preventDefault();
        selectSource(z.dataset.source);
      });
    }
    const padExtra = $('#pad-extra');
    if (padExtra) padExtra.addEventListener('click', function (e) {
      const z = e.target.closest('[data-source]');
      if (z) selectSource(z.dataset.source);
    });

    // Inspector
    const insp = $('#inspector');
    if (insp) {
      insp.addEventListener('click', onInspectorClick);
      insp.addEventListener('input', onInspectorInput);
      insp.addEventListener('change', onInspectorChange);
      insp.addEventListener('focusout', onInspectorFocusOut);
      insp.addEventListener('toggle', function (e) {
        const d = e.target && e.target.closest ? e.target.closest('.insp-more') : null;
        if (d) state.inspMoreOpen = !!d.open;
      }, true);
    }

    // Recommendations apply
    ['#rec-list', '#rec-mini'].forEach(function (sel) {
      const host = $(sel);
      if (host) host.addEventListener('click', function (e) {
        const b = e.target.closest('[data-apply-rec]');
        if (b && !b.disabled) applyRecommendation(b.dataset.applyRec);
      });
    });

    // Profiles
    const profSearch = $('#prof-search');
    if (profSearch) profSearch.addEventListener('input', function () {
      state.profileSearch = profSearch.value;
      renderProfilesList();
    });
    const newBtn = $('#btn-new-profile');
    if (newBtn) newBtn.addEventListener('click', newProfile);
    const profList = $('#prof-list');
    if (profList) profList.addEventListener('click', onProfileListClick);
    const profEditor = $('#profile-editor');
    if (profEditor) {
      profEditor.addEventListener('click', onProfileEditorClick);
      profEditor.addEventListener('input', onProfileEditorInput);
      profEditor.addEventListener('change', onProfileEditorChange);
      profEditor.addEventListener('focusout', onProfileEditorFocusOut);
    }

    // Overlay
    const ovHost = $('#screen-overlay');
    if (ovHost) {
      ovHost.addEventListener('click', onOverlayClick);
      ovHost.addEventListener('input', onOverlayInput);
      ovHost.addEventListener('change', onOverlayChange);
      ovHost.addEventListener('pointerdown', onOverlayStagePointerDown);
      ovHost.addEventListener('pointermove', onOverlayStagePointerMove);
      ovHost.addEventListener('pointerup', onOverlayStagePointerEnd);
      ovHost.addEventListener('pointercancel', onOverlayStagePointerEnd);
      ovHost.addEventListener('keydown', onOverlayStageKeyDown);
      const sysHostWp = $('#screen-system'); if (sysHostWp) { sysHostWp.addEventListener('input', onWallpaperTuneInput); sysHostWp.addEventListener('change', onWallpaperTuneInput); }
    }

    // System
    const sysHost = $('#screen-system');
    if (sysHost) {
      sysHost.addEventListener('click', onSystemClick);
      sysHost.addEventListener('input', onSystemInput);
      sysHost.addEventListener('change', onSystemChange);
    }

    // Logs
    const logsRefresh = $('#btn-logs-refresh');
    if (logsRefresh) logsRefresh.addEventListener('click', function () { fetchLogs(true); });
    const logsHost = $('#screen-logs');
    if (logsHost) {
      logsHost.addEventListener('click', function (e) {
        const b = e.target.closest('[data-log-filter]');
        if (!b) return;
        state.logFilter = b.dataset.logFilter === 'important' ? 'important' : 'all';
        renderLogs();
      });
      logsHost.addEventListener('change', function (e) {
        const el = e.target;
        if (!el || !el.matches || !el.matches('[data-app-select="log_level"]') || !state.config) return;
        if (!state.config.app) state.config.app = {};
        const v = el.value;
        state.config.app.log_level = (v === 'error' || v === 'warn' || v === 'debug') ? v : 'info';
        el.value = state.config.app.log_level;
        scheduleSave();
      });
    }

    // Boot retry
    const bootRetry = $('#boot-retry');
    if (bootRetry) bootRetry.addEventListener('click', function () {
      startFocusHeartbeat();
      showBootOverlay('loading');
      bootLoad(true);
    });

    // Focus / visibility (heartbeat, live stream, logs, link animations)
    window.addEventListener('focus', function () {
      startFocusHeartbeat();
      syncElectronikaCapture();
      if (ob.probeDone && !state.sessionExpired) state._skipHudOnce = true;
    });
    window.addEventListener('blur', function () {
      stopFocusHeartbeat(true);
      syncElectronikaCapture();
      if (ob.probeDone) settleLinkVisuals();
    });
    document.addEventListener('visibilitychange', function () {
      if (document.visibilityState === 'hidden') {
        stopFocusHeartbeat(true);
        stopLiveLoop();
        settleLinkVisuals();
        manageLogPolling();
        syncElectronikaCapture();
      } else {
        startFocusHeartbeat();
        if (state.booted && !state.sessionExpired) {
          startLiveLoop();
          manageLogPolling();
          syncElectronikaCapture();
        }
      }
    });
    window.addEventListener('pagehide', function () {
      if (electronikaCaptureOn) { electronikaCaptureOn = false; postElectronikaCapture(false, true); }
    });
    document.addEventListener('dsm:skin-change', function () {
      if (state.booted) { try { applyEffectsSettings(); } catch (_) { /* ignore */ } }
    });

    if (darkMq.addEventListener) darkMq.addEventListener('change', onSystemThemeChange);
    else if (darkMq.addListener) darkMq.addListener(onSystemThemeChange);
    window.addEventListener('resize', function () {
      if (FX.active) {
        const c = $('#fx-over');
        if (c) sizeFx(c);
      }
    });
    updateDaypart();
    startClock();
    startWallpaperPoll();
    if (state.config) applyEffectsSettings();
  }

  /* ---------------------------------------------------------------------- *
   *  Go
   * ---------------------------------------------------------------------- */
  window.DSMApp = {
    go: go,
    ensureAllowed: ensureScreenAllowed,
    state: function () { return state; },
    uiVariant: uiVariant,
    applyUiVariant: applyUiVariant
  };
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', init);
  else init();
})();
