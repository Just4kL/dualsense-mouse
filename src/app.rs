//! egui settings window (Russian UI): live controller view + tuned settings.

use crate::config::{self, CursorMode, DownChordAction, Settings};
use crate::dualsense::{
    Battery, BatteryState, ControllerState, Transport, TOUCHPAD_HEIGHT, TOUCHPAD_WIDTH,
};
use crate::engine::{EngineStats, TRIGGER_THRESHOLD};
use crate::log;
use crate::shared::{ActionEntry, Shared};
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Layout, Margin, Pos2, Rect, RichText, Sense,
    Stroke, StrokeKind, UiBuilder, Vec2,
};
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

// ---- Palette ---------------------------------------------------------------
const BG: Color32 = Color32::from_rgb(14, 16, 22);
const PANEL: Color32 = Color32::from_rgb(20, 23, 32);
const CARD: Color32 = Color32::from_rgb(25, 29, 40);
const CARD_HI: Color32 = Color32::from_rgb(34, 39, 54);
const CARD_BORDER: Color32 = Color32::from_rgb(43, 50, 67);
const TRACK: Color32 = Color32::from_rgb(12, 15, 22);
const TEXT: Color32 = Color32::from_rgb(232, 236, 244);
const MUTED: Color32 = Color32::from_rgb(140, 149, 168);
const DIM: Color32 = Color32::from_rgb(98, 107, 127);
const ACCENT: Color32 = Color32::from_rgb(96, 165, 250);
const TEAL: Color32 = Color32::from_rgb(45, 212, 191);
const PURPLE: Color32 = Color32::from_rgb(167, 139, 250);
const GREEN: Color32 = Color32::from_rgb(74, 222, 128);
const AMBER: Color32 = Color32::from_rgb(251, 191, 36);
const RED: Color32 = Color32::from_rgb(248, 113, 113);
const PINK: Color32 = Color32::from_rgb(244, 114, 182);

const SAVE_DEBOUNCE: Duration = Duration::from_millis(450);

/// Immutable per-frame copy of the shared live state.
#[derive(Default)]
struct Snapshot {
    connected: bool,
    has_state: bool,
    state: ControllerState,
    transport: Transport,
    battery: Option<Battery>,
    error: Option<String>,
    notice: Option<String>,
    stats: EngineStats,
    actions: Vec<ActionEntry>,
    inject_blocked: bool,
}

impl Snapshot {
    fn capture(shared: &Shared) -> Self {
        let Ok(live) = shared.live.lock() else {
            return Self::default();
        };
        let state = if live.has_state {
            live.state
        } else {
            neutral_state()
        };
        Self {
            connected: live.connected,
            has_state: live.has_state,
            state,
            transport: live.transport,
            battery: live.battery,
            error: live.error.clone(),
            notice: live.notice.clone(),
            stats: live.stats.clone(),
            actions: live.actions.iter().cloned().collect(),
            inject_blocked: live.inject_blocked,
        }
    }
}

fn neutral_state() -> ControllerState {
    ControllerState {
        lx: 128,
        ly: 128,
        rx: 128,
        ry: 128,
        full: true,
        ..ControllerState::default()
    }
}

pub struct App {
    shared: Arc<Shared>,
    threads: Arc<Mutex<Vec<JoinHandle<()>>>>,
    config_path: PathBuf,
    draft: Settings,
    dirty_since: Option<Instant>,
    saved_flash_until: Option<Instant>,
    save_error: Option<String>,
    last_save_error: Option<String>,
}

impl App {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        shared: Arc<Shared>,
        threads: Arc<Mutex<Vec<JoinHandle<()>>>>,
        config_path: PathBuf,
    ) -> Self {
        install_fonts(&cc.egui_ctx);
        install_style(&cc.egui_ctx);
        let draft = shared.settings_snapshot();
        Self {
            shared,
            threads,
            config_path,
            draft,
            dirty_since: None,
            saved_flash_until: None,
            save_error: None,
            last_save_error: None,
        }
    }

    /// Push the edited draft into the shared settings and schedule a save.
    fn apply_draft(&mut self) {
        self.draft = self.draft.clamped();
        self.shared.update_settings(self.draft.clone());
        self.dirty_since = Some(Instant::now());
    }

    fn handle_save(&mut self) {
        let Some(since) = self.dirty_since else {
            return;
        };
        if since.elapsed() < SAVE_DEBOUNCE {
            return;
        }
        match config::save_settings(&self.config_path, &self.draft) {
            Ok(()) => {
                self.dirty_since = None;
                self.save_error = None;
                self.last_save_error = None;
                self.saved_flash_until = Some(Instant::now() + Duration::from_secs(2));
                log::info(format!(
                    "Настройки сохранены: {}",
                    self.config_path.display()
                ));
            }
            Err(e) => {
                let msg = e.to_string();
                if self.last_save_error.as_deref() != Some(msg.as_str()) {
                    log::error(format!(
                        "Не удалось сохранить настройки ({}): {msg}",
                        self.config_path.display()
                    ));
                    self.last_save_error = Some(msg.clone());
                }
                self.save_error = Some(msg);
                self.dirty_since = Some(Instant::now()); // retry later
            }
        }
    }

    // ------------------------------------------------------------------
    // Top bar
    // ------------------------------------------------------------------

    fn top_bar(&mut self, ui: &mut egui::Ui, snap: &Snapshot) {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("DualSense Mouse").size(21.0).strong().color(TEXT));
                ui.label(
                    RichText::new("Геймпад как мышь и клавиатура")
                        .size(12.0)
                        .color(MUTED),
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let enabled = self.shared.is_enabled();
                let (label, fill, fg, stroke) = if enabled {
                    (
                        "●  Ввод включён",
                        Color32::from_rgb(22, 92, 52),
                        Color32::from_rgb(222, 252, 231),
                        GREEN.gamma_multiply(0.55),
                    )
                } else {
                    (
                        "○  Ввод на паузе",
                        Color32::from_rgb(70, 54, 16),
                        Color32::from_rgb(254, 243, 199),
                        AMBER.gamma_multiply(0.5),
                    )
                };
                let button = egui::Button::new(RichText::new(label).size(13.5).strong().color(fg))
                    .fill(fill)
                    .stroke(Stroke::new(1.0, stroke))
                    .corner_radius(CornerRadius::same(16))
                    .min_size(Vec2::new(172.0, 34.0));
                if ui
                    .add(button)
                    .on_hover_text(
                        "Главный выключатель. Пауза снимает все зажатые кнопки и клавиши; ввод с контроллера игнорируется, пока он выключен.",
                    )
                    .clicked()
                {
                    let new_value = !enabled;
                    self.shared.set_enabled(new_value);
                    if new_value {
                        self.shared.push_action("Ввод включён");
                    } else {
                        self.shared
                            .push_action("Ввод приостановлен — все нажатия сняты");
                    }
                }
                ui.add_space(2.0);
                battery_badge(ui, snap);
                ui.add_space(2.0);
                connection_pill(ui, snap);
                if self.shared.dry_run {
                    ui.add_space(2.0);
                    egui::Frame::new()
                        .fill(Color32::from_rgb(64, 48, 14))
                        .stroke(Stroke::new(1.0, AMBER.gamma_multiply(0.5)))
                        .corner_radius(CornerRadius::same(14))
                        .inner_margin(Margin::symmetric(12, 6))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new("Проверка (dry-run): ввод не отправляется")
                                    .size(12.0)
                                    .color(AMBER),
                            );
                        });
                }
            });
        });
    }

    // ------------------------------------------------------------------
    // Left panel: live controller state + action journal
    // ------------------------------------------------------------------

    fn left_panel(&mut self, ui: &mut egui::Ui, snap: &Snapshot) {
        let enabled = self.shared.is_enabled();
        let input_live = enabled && snap.connected && snap.has_state;
        let st = &snap.state;

        // Pin the action journal to the bottom of the left panel; the live
        // indicators above scroll if the window is too short to show them all.
        egui::Panel::bottom("journal_panel")
            .resizable(false)
            .frame(
                egui::Frame::new().fill(PANEL).inner_margin(Margin {
                    left: 0,
                    right: 0,
                    top: 8,
                    bottom: 0,
                }),
            )
            .show(ui, |ui| {
                ui.label(
                    RichText::new("ЖУРНАЛ ДЕЙСТВИЙ")
                        .size(11.0)
                        .strong()
                        .color(MUTED),
                );
                egui::Frame::new()
                    .fill(TRACK)
                    .stroke(Stroke::new(1.0, CARD_BORDER))
                    .corner_radius(CornerRadius::same(9))
                    .inner_margin(Margin::same(9))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        egui::ScrollArea::vertical()
                            .id_salt("journal_scroll")
                            .max_height(98.0)
                            .auto_shrink([false, false])
                            .stick_to_bottom(true)
                            .show(ui, |ui| {
                                if snap.actions.is_empty() {
                                    ui.label(
                                        RichText::new("Здесь появятся выполненные действия")
                                            .size(11.5)
                                            .color(DIM)
                                            .italics(),
                                    );
                                }
                                for entry in &snap.actions {
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(&entry.time)
                                                .size(11.0)
                                                .color(DIM)
                                                .monospace(),
                                        );
                                        ui.label(RichText::new(&entry.text).size(12.0).color(TEXT));
                                    });
                                }
                            });
                    });
            });

        egui::ScrollArea::vertical()
            .id_salt("live_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // Status banners
                if let Some(notice) = &snap.notice {
                    banner(
                        ui,
                        notice,
                        Color32::from_rgb(58, 46, 16),
                        AMBER.gamma_multiply(0.5),
                        Color32::from_rgb(254, 243, 199),
                    );
                }
                if !enabled {
                    banner(
                        ui,
                        "Ввод на паузе: нажатия не отправляются в Windows.",
                        Color32::from_rgb(58, 46, 16),
                        AMBER.gamma_multiply(0.5),
                        Color32::from_rgb(254, 243, 199),
                    );
                }
                if !snap.connected {
                    let text = snap
                        .error
                        .clone()
                        .unwrap_or_else(|| "DualSense не найден. Подключите контроллер по USB или Bluetooth.".to_string());
                    banner(
                        ui,
                        &text,
                        Color32::from_rgb(30, 36, 50),
                        CARD_BORDER,
                        MUTED,
                    );
                } else if !snap.has_state {
                    banner(
                        ui,
                        "Контроллер открыт, ожидание первых данных…",
                        Color32::from_rgb(24, 42, 46),
                        TEAL.gamma_multiply(0.4),
                        TEXT,
                    );
                }

                // ---- Sticks ----
                section_label(ui, "СТИКИ");
                let left_footer = if input_live {
                    let speed = snap.stats.stick_vx.hypot(snap.stats.stick_vy);
                    if speed > 2.0 {
                        format!("{speed:.0} px/с")
                    } else {
                        "наклон — движение курсора".to_string()
                    }
                } else if !enabled {
                    "ввод на паузе".to_string()
                } else {
                    "нет данных".to_string()
                };
                let right_footer = if input_live {
                    let rate = snap.stats.scroll_h_rate;
                    if rate.abs() > 0.05 {
                        format!(
                            "{:.1} зн/с {}",
                            rate.abs(),
                            if rate > 0.0 { "вправо" } else { "влево" }
                        )
                    } else {
                        "листание ← →".to_string()
                    }
                } else if !enabled {
                    "ввод на паузе".to_string()
                } else {
                    "нет данных".to_string()
                };
                // Two equal columns with explicit rects so both cells start at
                // the same y regardless of their content heights.
                let col_gap = 10.0;
                let full_w = ui.available_width();
                let col_w = ((full_w - col_gap) / 2.0).max(120.0);

                let stick_h = 192.0;
                let (row, _) =
                    ui.allocate_exact_size(Vec2::new(full_w, stick_h), Sense::hover());
                let left_rect = Rect::from_min_size(row.min, Vec2::new(col_w, stick_h));
                let right_rect = Rect::from_min_size(
                    Pos2::new(row.max.x - col_w, row.min.y),
                    Vec2::new(col_w, stick_h),
                );
                let stick_layout = Layout::top_down(Align::Center);
                ui.scope_builder(
                    UiBuilder::new().max_rect(left_rect).layout(stick_layout),
                    |ui| {
                        stick_widget(
                            ui,
                            "Левый стик",
                            "курсор",
                            st.lx,
                            st.ly,
                            ACCENT,
                            input_live,
                            self.draft.stick_deadzone,
                            &left_footer,
                        );
                    },
                );
                ui.scope_builder(
                    UiBuilder::new().max_rect(right_rect).layout(stick_layout),
                    |ui| {
                        stick_widget(
                            ui,
                            "Правый стик",
                            "прокрутка ← →",
                            st.rx,
                            st.ry,
                            PURPLE,
                            input_live,
                            self.draft.scroll_deadzone,
                            &right_footer,
                        );
                    },
                );

                // ---- Touchpad ----
                section_label(ui, "ТАЧПАД");
                touchpad_widget(ui, snap, input_live);

                // ---- Triggers ----
                section_label(ui, "КУРКИ");
                let trig_h = 46.0;
                let (row, _) =
                    ui.allocate_exact_size(Vec2::new(full_w, trig_h), Sense::hover());
                let left_rect = Rect::from_min_size(row.min, Vec2::new(col_w, trig_h));
                let right_rect = Rect::from_min_size(
                    Pos2::new(row.max.x - col_w, row.min.y),
                    Vec2::new(col_w, trig_h),
                );
                let trig_layout = Layout::top_down(Align::LEFT);
                ui.scope_builder(
                    UiBuilder::new().max_rect(left_rect).layout(trig_layout),
                    |ui| {
                        trigger_bar(
                            ui,
                            "L2",
                            "Telegram",
                            st.l2,
                            st.l2_active(TRIGGER_THRESHOLD),
                            AMBER,
                            col_w,
                        );
                    },
                );
                ui.scope_builder(
                    UiBuilder::new().max_rect(right_rect).layout(trig_layout),
                    |ui| {
                        trigger_bar(
                            ui,
                            "R2",
                            "Enter",
                            st.r2,
                            st.r2_active(TRIGGER_THRESHOLD),
                            PINK,
                            col_w,
                        );
                    },
                );

                // ---- Buttons ----
                section_label(ui, "КНОПКИ");
                ui.horizontal_wrapped(|ui| {
                    chip(ui, "×  ЛКМ", st.cross, ACCENT);
                    chip(ui, "○  ПКМ", st.circle, RED);
                    chip(ui, "□  Ctrl+C", st.square, PINK);
                    chip(ui, "△  Esc", st.triangle, GREEN);
                    chip(ui, "L1  Alt+Tab", st.l1, ACCENT);
                    chip(ui, "R1  Ctrl+V с □", st.r1, PINK);
                    chip(ui, "L2  Telegram", st.l2_active(TRIGGER_THRESHOLD), AMBER);
                    chip(ui, "R2  Enter", st.r2_active(TRIGGER_THRESHOLD), PINK);
                    chip(ui, "D-pad ↑  свернуть с □", st.dpad_up, ACCENT);
                    chip(ui, "D-pad ↓  закрыть с □", st.dpad_down, RED);
                });
                ui.add_space(2.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    ui.spacing_mut().item_spacing.y = 5.0;
                    small_chip(ui, "Create", st.create);
                    small_chip(ui, "Options", st.options);
                    small_chip(ui, "PS", st.ps);
                    small_chip(ui, "Mute", st.mute);
                    small_chip(ui, "L3", st.l3);
                    small_chip(ui, "R3", st.r3);
                    small_chip(ui, "клик тачпада", st.touchpad_click);
                });
                ui.add_space(4.0);
            });
    }

    // ------------------------------------------------------------------
    // Central panel: settings
    // ------------------------------------------------------------------

    fn central(&mut self, ui: &mut egui::Ui, snap: &Snapshot) {
        egui::ScrollArea::vertical()
            .id_salt("settings_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Настройки").size(20.0).strong().color(TEXT));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let reset = ui
                            .button("Сбросить по умолчанию")
                            .on_hover_text("Вернуть все параметры к исходным значениям");
                        if reset.clicked() {
                            self.draft = Settings::default();
                            self.apply_draft();
                            log::info("Настройки сброшены на значения по умолчанию");
                        }
                        ui.add_space(6.0);
                        let (text, color) = if let Some(err) = &self.save_error {
                            (format!("Ошибка сохранения: {err}"), RED)
                        } else if self.dirty_since.is_some() {
                            ("Сохранение…".to_string(), AMBER)
                        } else if self
                            .saved_flash_until
                            .map_or(false, |t| Instant::now() < t)
                        {
                            ("✓ Настройки сохранены".to_string(), GREEN)
                        } else {
                            (String::new(), MUTED)
                        };
                        if !text.is_empty() {
                            ui.label(RichText::new(text).size(12.0).color(color));
                        }
                    });
                });
                ui.label(
                    RichText::new("Изменения применяются сразу и автоматически сохраняются в config.json.")
                        .size(12.0)
                        .color(MUTED),
                );
                ui.add_space(6.0);

                if snap.inject_blocked {
                    banner(
                        ui,
                        "Windows блокирует отправку ввода (SendInput): активное окно запущено от имени администратора. Запустите DualSense Mouse от администратора или переключитесь на обычное окно.",
                        Color32::from_rgb(64, 28, 28),
                        RED.gamma_multiply(0.55),
                        Color32::from_rgb(254, 226, 226),
                    );
                }

                self.card_stick(ui);
                self.card_scroll(ui);
                self.card_touchpad(ui, snap);
                self.card_system(ui);
                self.cheat_sheet(ui);
                ui.add_space(12.0);
            });
    }

    fn card_stick(&mut self, ui: &mut egui::Ui) {
        let before = self.draft.clone();
        card(ui, "Курсор — левый стик", ACCENT, |ui| {
            let s = &mut self.draft;
            slider_row(
                ui,
                "Скорость курсора",
                "Максимальная скорость при полном отклонении стика.",
                &mut s.stick_speed,
                200.0..=4000.0,
                " px/с",
                0,
            );
            slider_row(
                ui,
                "Мёртвая зона",
                "Наклон меньше этого значения игнорируется (защита от дрейфа стика).",
                &mut s.stick_deadzone,
                0.0..=0.40,
                "",
                2,
            );
            slider_row(
                ui,
                "Кривая отклика",
                "1 — линейно; больше — плавный старт и быстрый разгон у края.",
                &mut s.stick_curve,
                0.5..=4.0,
                "",
                2,
            );
            slider_row(
                ui,
                "Сглаживание",
                "Скорость нарастает плавнее; 0 — мгновенный отклик.",
                &mut s.stick_smoothing_ms,
                0.0..=100.0,
                " мс",
                0,
            );
        });
        if self.draft != before {
            self.apply_draft();
        }
    }

    fn card_scroll(&mut self, ui: &mut egui::Ui) {
        let before = self.draft.clone();
        card(ui, "Прокрутка — правый стик", PURPLE, |ui| {
            ui.label(
                RichText::new("Правый стик листает только влево-вправо и никогда не двигает курсор.")
                    .size(12.0)
                    .color(MUTED),
            );
            ui.add_space(4.0);
            let s = &mut self.draft;
            slider_row(
                ui,
                "Скорость ← →",
                "Полное отклонение стика, прокруток в секунду.",
                &mut s.scroll_h_speed,
                2.0..=30.0,
                " зн/с",
                1,
            );
            slider_row(
                ui,
                "Мёртвая зона",
                "Наклон меньше этого значения не прокручивает.",
                &mut s.scroll_deadzone,
                0.0..=0.50,
                "",
                2,
            );
            slider_row(
                ui,
                "Кривая отклика",
                "Больше — медленнее старт и быстрее разгон у края.",
                &mut s.scroll_curve,
                0.5..=4.0,
                "",
                2,
            );
            ui.add_space(4.0);
            ui.checkbox(&mut s.scroll_invert_h, "Инвертировать горизонтальную прокрутку")
                .on_hover_text("Поменять местами направления «влево» и «вправо»");
            ui.checkbox(&mut s.scroll_smooth, "Плавная прокрутка мелкими шагами")
                .on_hover_text(
                    "Отправляет дробные импульсы колеса (40 вместо 120). Браузеры и современные приложения листают плавнее; старые программы могут их игнорировать.",
                );
            ui.checkbox(
                &mut s.scroll_vertical,
                "Разрешить вертикальную прокрутку (стик ↑ ↓)",
            )
            .on_hover_text(
                "По умолчанию выключено: правый стик прокручивает только влево-вправо. Если включить — отклонение стика вверх/вниз начнёт прокручивать страницу.",
            );
            if s.scroll_vertical {
                slider_row(
                    ui,
                    "Скорость ↑ ↓",
                    "Полное отклонение стика вверх/вниз, прокруток в секунду.",
                    &mut s.scroll_v_speed,
                    2.0..=30.0,
                    " зн/с",
                    1,
                );
            }
        });
        if self.draft != before {
            self.apply_draft();
        }
    }

    fn card_touchpad(&mut self, ui: &mut egui::Ui, snap: &Snapshot) {
        let before = self.draft.clone();
        let stats = snap.stats.clone();
        card(ui, "Тачпад — точное позиционирование", TEAL, |ui| {
            ui.label(
                RichText::new(
                    "Чем быстрее движется палец, тем сильнее ускоряется курсор; медленное движение — точное.",
                )
                .size(12.0)
                .color(MUTED),
            );
            ui.add_space(4.0);
            let s = &mut self.draft;
            slider_row(
                ui,
                "Базовая чувствительность",
                "Сколько пикселей курсора даёт одна единица тачпада (1920×1080) при медленном движении.",
                &mut s.tp_base_sensitivity,
                0.3..=2.5,
                " px/ед",
                2,
            );
            slider_row(
                ui,
                "Сила ускорения",
                "Прибавка к чувствительности на опорной скорости; 0 — без ускорения.",
                &mut s.tp_accel_strength,
                0.0..=4.0,
                "",
                2,
            );
            slider_row(
                ui,
                "Максимум ускорения",
                "Потолок множителя чувствительности.",
                &mut s.tp_accel_max,
                1.0..=8.0,
                "×",
                1,
            );
            slider_row(
                ui,
                "Опорная скорость",
                "Скорость пальца (единиц тачпада в секунду), на которой ускорение достигает «1 + сила».",
                &mut s.tp_accel_ref,
                500.0..=6000.0,
                " ед/с",
                0,
            );
            slider_row(
                ui,
                "Кривая ускорения",
                "Больше — ускорение включается резче при быстром движении.",
                &mut s.tp_accel_exp,
                0.5..=2.5,
                "",
                2,
            );
            slider_row(
                ui,
                "Сглаживание скорости",
                "Усредняет скорость пальца, чтобы множитель не дёргался.",
                &mut s.tp_smoothing_ms,
                10.0..=150.0,
                " мс",
                0,
            );
            ui.add_space(2.0);
            egui::Frame::new()
                .fill(Color32::from_rgb(18, 36, 42))
                .stroke(Stroke::new(1.0, TEAL.gamma_multiply(0.35)))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(10, 7))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!(
                                "Сейчас: скорость пальца {:.0} ед/с",
                                stats.touch_speed
                            ))
                            .size(12.0)
                            .color(TEXT),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!("множитель ×{:.2}", stats.touch_gain))
                                    .size(12.0)
                                    .strong()
                                    .color(TEAL),
                            );
                        });
                    });
                });
        });
        if self.draft != before {
            self.apply_draft();
        }
    }

    fn card_system(&mut self, ui: &mut egui::Ui) {
        let before = self.draft.clone();
        let config_display = self.config_path.display().to_string();
        let config_dir = self.config_path.parent().map(Path::to_path_buf);
        card(ui, "Кнопки, система и сохранение", AMBER, |ui| {
            ui.horizontal(|ui| {
                field_label(ui, "Перемещение курсора");
                egui::ComboBox::from_id_salt("cursor_mode")
                    .width(390.0)
                    .selected_text(self.draft.cursor_mode.label())
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut self.draft.cursor_mode,
                            CursorMode::Absolute,
                            CursorMode::Absolute.label(),
                        );
                        ui.selectable_value(
                            &mut self.draft.cursor_mode,
                            CursorMode::Relative,
                            CursorMode::Relative.label(),
                        );
                    });
            });
            ui.label(
                RichText::new(match self.draft.cursor_mode {
                    CursorMode::Absolute => {
                        "Абсолютный режим: программа сама точно задаёт позицию курсора и обходит акселерацию Windows. Рекомендуется."
                    }
                    CursorMode::Relative => {
                        "Относительный режим: как обычная мышь; поверх нашей кривой действует «ускорение указателя» Windows."
                    }
                })
                .size(11.0)
                .color(MUTED),
            );
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                field_label(ui, "□ + D-pad ↓");
                egui::ComboBox::from_id_salt("down_chord_action")
                    .width(390.0)
                    .selected_text(self.draft.down_chord_action.label())
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut self.draft.down_chord_action,
                            DownChordAction::Close,
                            DownChordAction::Close.label(),
                        );
                        ui.selectable_value(
                            &mut self.draft.down_chord_action,
                            DownChordAction::Minimize,
                            DownChordAction::Minimize.label(),
                        );
                    });
            });
            ui.label(
                RichText::new(
                    "Комбинация «□ + D-pad ↑» всегда сворачивает окно (Win+↓), независимо от этого выбора.",
                )
                .size(11.0)
                .color(MUTED),
            );
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Файл настроек:").size(12.0).color(MUTED));
                ui.label(RichText::new(&config_display).size(12.0).color(TEXT));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("Открыть папку").clicked() {
                        if let Some(dir) = &config_dir {
                            let _ = std::fs::create_dir_all(dir);
                            let _ = std::process::Command::new("explorer").arg(dir).spawn();
                        }
                    }
                });
            });
            ui.label(
                RichText::new(
                    "Изменения применяются сразу и сохраняются автоматически. Для окон, запущенных от администратора, программу тоже нужно запускать от администратора.",
                )
                .size(11.0)
                .color(MUTED),
            );
        });
        if self.draft != before {
            self.apply_draft();
        }
    }

    fn cheat_sheet(&mut self, ui: &mut egui::Ui) {
        egui::Frame::new()
            .fill(CARD)
            .stroke(Stroke::new(1.0, CARD_BORDER))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::same(14))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                egui::CollapsingHeader::new(
                    RichText::new("Все назначения кнопок").size(15.0).strong().color(TEXT),
                )
                .default_open(true)
                .show(ui, |ui| {
                    egui::Grid::new("cheat_grid")
                        .num_columns(2)
                        .spacing([22.0, 7.0])
                        .max_col_width(560.0)
                        .show(ui, |ui| {
                            cheat_row(ui, "Левый стик", "Курсор: чем сильнее наклон, тем быстрее движение");
                            cheat_row(ui, "Правый стик ← →", "Прокрутка влево-вправо; курсор при этом не двигается");
                            cheat_row(ui, "Тачпад", "Точное позиционирование курсора с ускорением по скорости пальца");
                            cheat_row(ui, "× Крест", "ЛКМ: нажатие и отпускание (удержание — перетаскивание)");
                            cheat_row(ui, "○ Круг", "ПКМ / контекстное меню");
                            cheat_row(ui, "△ Треугольник", "Esc");
                            cheat_row(ui, "□ Квадрат (отпустить)", "Ctrl+C — копировать");
                            cheat_row(ui, "□ + R1", "Ctrl+V — вставить; порядок нажатия не важен, Ctrl+C не срабатывает");
                            cheat_row(ui, "□ + D-pad ↓", "Закрыть окно (Alt+F4) или свернуть (Win+↓) — выбирается выше");
                            cheat_row(ui, "□ + D-pad ↑", "Свернуть окно (Win+↓)");
                            cheat_row(ui, "L1", "Alt+Tab — переключение окон (наш вариант)");
                            cheat_row(ui, "L2", "Открыть Telegram: tg://, затем Telegram.exe, затем web.telegram.org");
                            cheat_row(ui, "R2", "Enter — подтвердить; при удержании клавиша повторяется");
                        });
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(
                            "Create, Options, PS, Mute, L3, R3, клик тачпада и R1 отдельно пока без действий — они видны в индикаторах слева.",
                        )
                        .size(11.0)
                        .color(MUTED),
                    );
                });
            });
        ui.add_space(4.0);
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let snap = Snapshot::capture(&self.shared);

        egui::Panel::top("top_bar")
            .frame(
                egui::Frame::new()
                    .fill(PANEL)
                    .inner_margin(Margin::symmetric(18, 12)),
            )
            .show(ui, |ui| {
                self.top_bar(ui, &snap);
            });

        egui::Panel::left("live_panel")
            .resizable(false)
            .exact_size(376.0)
            .frame(
                egui::Frame::new()
                    .fill(PANEL)
                    .inner_margin(Margin::symmetric(16, 12)),
            )
            .show(ui, |ui| {
                self.left_panel(ui, &snap);
            });

        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(BG)
                    .inner_margin(Margin::symmetric(18, 14)),
            )
            .show(ui, |ui| {
                self.central(ui, &snap);
            });

        self.handle_save();
        ui.ctx().request_repaint_after(Duration::from_millis(33));
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.shared.running.store(false, Ordering::Relaxed);
        if let Ok(mut handles) = self.threads.lock() {
            for handle in handles.drain(..) {
                let _ = handle.join();
            }
        }
        match config::save_settings(&self.config_path, &self.draft) {
            Ok(()) => log::info("Настройки сохранены при выходе"),
            Err(e) => log::error(format!("Не удалось сохранить настройки при выходе: {e}")),
        }
        log::info("Приложение завершено");
    }
}

// ---------------------------------------------------------------------------
// Fonts & style
// ---------------------------------------------------------------------------

fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let fonts_dir = std::env::var_os("WINDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
        .join("Fonts");
    // Segoe UI has full Cyrillic coverage; Segoe UI Symbol adds □ ○ △ × arrows.
    for (name, file, primary) in [
        ("segoe_ui", "segoeui.ttf", true),
        ("segoe_sym", "seguisym.ttf", false),
    ] {
        let path = fonts_dir.join(file);
        if let Ok(bytes) = std::fs::read(&path) {
            fonts
                .font_data
                .insert(name.to_owned(), Arc::new(egui::FontData::from_owned(bytes)));
            for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                let list = fonts.families.entry(family).or_default();
                if primary {
                    list.insert(0, name.to_owned());
                } else {
                    list.push(name.to_owned());
                }
            }
        }
    }
    ctx.set_fonts(fonts);
}

fn install_style(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|style| {
        style.spacing.item_spacing = Vec2::new(8.0, 7.0);
        style.spacing.button_padding = Vec2::new(10.0, 5.0);
        style.spacing.slider_width = 230.0;
        style.spacing.interact_size = Vec2::new(40.0, 24.0);
        style.spacing.combo_width = 200.0;

        style.visuals.panel_fill = BG;
        style.visuals.window_fill = CARD;
        style.visuals.extreme_bg_color = TRACK;
        style.visuals.faint_bg_color = Color32::from_rgb(26, 30, 42);
        style.visuals.selection.bg_fill = Color32::from_rgb(37, 78, 120);
        style.visuals.selection.stroke = Stroke::new(1.0, ACCENT);
        style.visuals.hyperlink_color = ACCENT;

        style.visuals.widgets.noninteractive.bg_fill = CARD;
        style.visuals.widgets.noninteractive.weak_bg_fill = CARD;
        style.visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, CARD_BORDER);
        style.visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);

        style.visuals.widgets.inactive.bg_fill = CARD_HI;
        style.visuals.widgets.inactive.weak_bg_fill = CARD_HI;
        style.visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, Color32::from_rgb(54, 62, 82));
        style.visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT);
        style.visuals.widgets.inactive.corner_radius = CornerRadius::same(7);

        style.visuals.widgets.hovered.bg_fill = Color32::from_rgb(48, 57, 78);
        style.visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(48, 57, 78);
        style.visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT.gamma_multiply(0.7));
        style.visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, Color32::WHITE);
        style.visuals.widgets.hovered.corner_radius = CornerRadius::same(7);

        style.visuals.widgets.active.bg_fill = Color32::from_rgb(58, 70, 96);
        style.visuals.widgets.active.weak_bg_fill = Color32::from_rgb(58, 70, 96);
        style.visuals.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT);
        style.visuals.widgets.active.fg_stroke = Stroke::new(1.0, Color32::WHITE);
        style.visuals.widgets.active.corner_radius = CornerRadius::same(7);

        style.visuals.widgets.open = style.visuals.widgets.inactive;
    });
}

// ---------------------------------------------------------------------------
// Reusable widgets
// ---------------------------------------------------------------------------

fn card(ui: &mut egui::Ui, title: &str, accent: Color32, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0, CARD_BORDER))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(Vec2::new(10.0, 12.0), Sense::hover());
                ui.painter().circle_filled(r.center(), 4.5, accent);
                ui.label(RichText::new(title).size(15.5).strong().color(TEXT));
            });
            ui.add_space(4.0);
            add(ui);
        });
    ui.add_space(10.0);
}

fn slider_row(
    ui: &mut egui::Ui,
    label: &str,
    hint: &str,
    value: &mut f32,
    range: RangeInclusive<f32>,
    suffix: &str,
    decimals: usize,
) {
    ui.horizontal(|ui| {
        ui.allocate_ui_with_layout(
            Vec2::new(212.0, 22.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.label(RichText::new(label).size(13.0).color(TEXT));
            },
        );
        let slider = egui::Slider::new(value, range)
            .suffix(suffix.to_string())
            .fixed_decimals(decimals)
            .trailing_fill(true);
        ui.add(slider);
    });
    if !hint.is_empty() {
        ui.label(RichText::new(hint).size(11.0).color(MUTED));
    }
    ui.add_space(3.0);
}

fn field_label(ui: &mut egui::Ui, text: &str) {
    ui.allocate_ui_with_layout(
        Vec2::new(212.0, 22.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.label(RichText::new(text).size(13.0).color(TEXT));
        },
    );
}

fn banner(ui: &mut egui::Ui, text: &str, fill: Color32, stroke: Color32, text_color: Color32) {
    egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, stroke))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new(text).size(12.0).color(text_color));
        });
    ui.add_space(8.0);
}

fn section_label(ui: &mut egui::Ui, text: &str) {
    ui.add_space(6.0);
    ui.label(RichText::new(text).size(11.0).strong().color(MUTED));
}

fn connection_pill(ui: &mut egui::Ui, snap: &Snapshot) {
    let (dot, text, border, text_col) = if snap.connected && snap.has_state {
        (
            GREEN,
            format!("DualSense · {}", snap.transport.label()),
            GREEN.gamma_multiply(0.45),
            TEXT,
        )
    } else if snap.connected {
        (
            AMBER,
            "DualSense · подключение…".to_string(),
            AMBER.gamma_multiply(0.45),
            TEXT,
        )
    } else {
        (
            Color32::from_rgb(120, 128, 145),
            "Контроллер не найден".to_string(),
            CARD_BORDER,
            MUTED,
        )
    };
    let (rect, _) = ui.allocate_exact_size(Vec2::new(210.0, 30.0), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect(
        rect,
        CornerRadius::same(15),
        Color32::from_rgb(26, 31, 42),
        Stroke::new(1.0, border),
        StrokeKind::Inside,
    );
    let center_y = rect.center().y;
    painter.circle_filled(
        Pos2::new(rect.left() + 17.0, center_y),
        7.5,
        dot.gamma_multiply(0.25),
    );
    painter.circle_filled(Pos2::new(rect.left() + 17.0, center_y), 4.0, dot);
    painter.text(
        Pos2::new(rect.left() + 31.0, center_y),
        Align2::LEFT_CENTER,
        text,
        FontId::proportional(12.5),
        text_col,
    );
}

fn battery_badge(ui: &mut egui::Ui, snap: &Snapshot) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(156.0, 30.0), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect(
        rect,
        CornerRadius::same(15),
        Color32::from_rgb(26, 31, 42),
        Stroke::new(1.0, CARD_BORDER),
        StrokeKind::Inside,
    );
    let body = Rect::from_min_size(
        Pos2::new(rect.left() + 11.0, rect.center().y - 6.0),
        Vec2::new(24.0, 12.0),
    );
    painter.rect_stroke(
        body,
        CornerRadius::same(2),
        Stroke::new(1.2, MUTED),
        StrokeKind::Inside,
    );
    painter.rect_filled(
        Rect::from_min_size(
            Pos2::new(body.right() + 0.5, body.center().y - 2.5),
            Vec2::new(2.5, 5.0),
        ),
        CornerRadius::same(1),
        MUTED,
    );

    let (text, color) = match (&snap.battery, snap.connected) {
        (Some(b), true) => {
            let low = b.percent <= 20 && b.state != BatteryState::Charging;
            let col = match b.state {
                BatteryState::Charging => AMBER,
                BatteryState::Charged => GREEN,
                _ if low => RED,
                _ => GREEN,
            };
            let frac = (b.percent as f32 / 100.0).clamp(0.0, 1.0);
            let inner_w = body.width() - 4.0;
            let fill_w = (inner_w * frac).max(if b.percent > 0 { 2.0 } else { 0.0 });
            if fill_w > 0.0 {
                painter.rect_filled(
                    Rect::from_min_size(
                        Pos2::new(body.left() + 2.0, body.top() + 2.0),
                        Vec2::new(fill_w, body.height() - 4.0),
                    ),
                    CornerRadius::same(1),
                    col,
                );
            }
            let suffix = match b.state {
                BatteryState::Charging => " · зарядка",
                BatteryState::Charged => " · заряжен",
                BatteryState::Discharging => "",
                BatteryState::Unknown => " · ?",
            };
            (format!("{}%{suffix}", b.percent), col)
        }
        _ => ("Батарея: —".to_string(), MUTED),
    };
    painter.text(
        Pos2::new(rect.left() + 45.0, rect.center().y),
        Align2::LEFT_CENTER,
        text,
        FontId::proportional(12.0),
        color,
    );
}

#[allow(clippy::too_many_arguments)]
fn stick_widget(
    ui: &mut egui::Ui,
    title: &str,
    subtitle: &str,
    raw_x: u8,
    raw_y: u8,
    color: Color32,
    live: bool,
    deadzone: f32,
    footer: &str,
) {
    ui.label(RichText::new(title).size(13.0).strong().color(TEXT));
    ui.label(RichText::new(subtitle).size(11.0).color(MUTED));
    let size = 100.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(size, size), Sense::hover());
    let painter = ui.painter_at(rect);
    let center = rect.center();
    let radius = size * 0.42;
    painter.circle_filled(center, radius + 7.0, TRACK);
    painter.circle_stroke(center, radius + 7.0, Stroke::new(1.0, CARD_BORDER));
    let dz = deadzone.clamp(0.0, 0.95) as f32;
    if dz > 0.02 {
        painter.circle_stroke(
            center,
            radius * dz,
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 22)),
        );
    }
    let grid = Stroke::new(1.0, Color32::from_rgb(42, 49, 66));
    painter.line_segment(
        [
            Pos2::new(center.x - radius, center.y),
            Pos2::new(center.x + radius, center.y),
        ],
        grid,
    );
    painter.line_segment(
        [
            Pos2::new(center.x, center.y - radius),
            Pos2::new(center.x, center.y + radius),
        ],
        grid,
    );

    let nx = ((raw_x as f32 - 128.0) / 127.0).clamp(-1.0, 1.0);
    let ny = ((raw_y as f32 - 128.0) / 127.0).clamp(-1.0, 1.0);
    let mag = (nx * nx + ny * ny).sqrt();
    let active = live && mag > dz.max(0.02);
    let dot = Pos2::new(center.x + nx * radius, center.y + ny * radius);
    if mag > 0.02 {
        painter.line_segment(
            [center, dot],
            Stroke::new(2.0, color.gamma_multiply(if active { 0.7 } else { 0.25 })),
        );
    }
    let dot_color = if active {
        color
    } else if live {
        Color32::from_rgb(150, 160, 182)
    } else {
        Color32::from_rgb(86, 95, 114)
    };
    if active {
        painter.circle_filled(dot, 14.0, color.gamma_multiply(0.22));
    }
    painter.circle_filled(dot, 9.0, dot_color);
    painter.circle_stroke(
        dot,
        9.0,
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 70)),
    );
    ui.add_space(1.0);
    ui.label(
        RichText::new(footer)
            .size(11.5)
            .color(if active { color } else { MUTED }),
    );
}

fn touchpad_widget(ui: &mut egui::Ui, snap: &Snapshot, input_live: bool) {
    let st = &snap.state;
    let width = ui.available_width().clamp(180.0, 300.0);
    let height = width * (TOUCHPAD_HEIGHT as f32 / TOUCHPAD_WIDTH as f32);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect(
        rect,
        CornerRadius::same(10),
        TRACK,
        Stroke::new(1.0, if input_live { CARD_BORDER } else { Color32::from_rgb(32, 37, 51) }),
        StrokeKind::Inside,
    );
    let grid = Stroke::new(1.0, Color32::from_rgb(27, 32, 45));
    for i in 1..4 {
        let x = rect.left() + rect.width() * i as f32 / 4.0;
        painter.line_segment(
            [
                Pos2::new(x, rect.top() + 8.0),
                Pos2::new(x, rect.bottom() - 8.0),
            ],
            grid,
        );
    }
    for j in 1..3 {
        let y = rect.top() + rect.height() * j as f32 / 3.0;
        painter.line_segment(
            [
                Pos2::new(rect.left() + 8.0, y),
                Pos2::new(rect.right() - 8.0, y),
            ],
            grid,
        );
    }

    if !st.full {
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            "Нет данных тачпада (простой Bluetooth-режим)",
            FontId::proportional(11.5),
            MUTED,
        );
    } else if !st.touch[0].active && !st.touch[1].active {
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            "Коснитесь тачпада",
            FontId::proportional(12.5),
            DIM,
        );
    }

    if st.full {
        for (i, tp) in st.touch.iter().enumerate() {
            if !tp.active {
                continue;
            }
            let primary = i == 0 || !st.touch[0].active;
            let pad = 10.0;
            let p = Pos2::new(
                rect.left() + pad + (tp.x as f32 / (TOUCHPAD_WIDTH - 1) as f32) * (rect.width() - 2.0 * pad),
                rect.top() + pad + (tp.y as f32 / (TOUCHPAD_HEIGHT - 1) as f32) * (rect.height() - 2.0 * pad),
            );
            let col = if primary {
                TEAL
            } else {
                Color32::from_rgb(125, 211, 252)
            };
            if primary {
                painter.circle_filled(p, 13.0, col.gamma_multiply(0.22));
                painter.circle_stroke(p, 13.0, Stroke::new(1.0, col.gamma_multiply(0.55)));
            }
            painter.circle_filled(p, 6.0, col);
            let label_pos = if p.y > rect.top() + 26.0 {
                Pos2::new(p.x + 12.0, p.y - 10.0)
            } else {
                Pos2::new(p.x + 12.0, p.y + 18.0)
            };
            let anchor = if p.y > rect.top() + 26.0 {
                Align2::LEFT_BOTTOM
            } else {
                Align2::LEFT_TOP
            };
            painter.text(
                label_pos,
                anchor,
                format!("{}: {}×{}", if primary { "осн." } else { "2-й" }, tp.x, tp.y),
                FontId::proportional(10.0),
                MUTED,
            );
        }
    }

    ui.add_space(3.0);
    ui.horizontal(|ui| {
        let speed_text = if input_live {
            format!("Скорость пальца: {:.0} ед/с", snap.stats.touch_speed)
        } else {
            "Скорость пальца: —".to_string()
        };
        ui.label(RichText::new(speed_text).size(11.5).color(MUTED));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let gain = snap.stats.touch_gain;
            ui.label(
                RichText::new(format!("Множитель ×{gain:.2}"))
                    .size(11.5)
                    .color(if input_live { TEAL } else { MUTED }),
            );
        });
    });
}

#[allow(clippy::too_many_arguments)]
fn trigger_bar(
    ui: &mut egui::Ui,
    label: &str,
    action: &str,
    value: u8,
    active: bool,
    color: Color32,
    width: f32,
) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(label)
                .size(13.0)
                .strong()
                .color(if active { color } else { TEXT }),
        );
        ui.label(RichText::new(format!("→ {action}")).size(11.5).color(MUTED));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(
                RichText::new(format!("{value}"))
                    .size(11.0)
                    .color(if active { color } else { MUTED })
                    .monospace(),
            );
        });
    });
    ui.add_space(-2.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 9.0), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::same(4), TRACK);
    let frac = value as f32 / 255.0;
    let fill_w = (rect.width() * frac).max(if value > 0 { 2.0 } else { 0.0 });
    if fill_w > 0.0 {
        let fill = Rect::from_min_size(rect.min, Vec2::new(fill_w, rect.height()));
        painter.rect_filled(
            fill,
            CornerRadius::same(4),
            if active { color } else { color.gamma_multiply(0.55) },
        );
    }
}

fn chip(ui: &mut egui::Ui, text: &str, active: bool, color: Color32) {
    paint_chip(ui, text, active, color, 12.0);
}

fn small_chip(ui: &mut egui::Ui, text: &str, active: bool) {
    paint_chip_padded(
        ui,
        text,
        active,
        Color32::from_rgb(148, 163, 184),
        10.5,
        Vec2::new(6.0, 3.0),
    );
}

fn paint_chip(ui: &mut egui::Ui, text: &str, active: bool, color: Color32, font_size: f32) {
    paint_chip_padded(ui, text, active, color, font_size, Vec2::new(8.0, 4.0));
}

fn paint_chip_padded(
    ui: &mut egui::Ui,
    text: &str,
    active: bool,
    color: Color32,
    font_size: f32,
    pad: Vec2,
) {
    let fg = if active {
        Color32::from_rgb(10, 13, 20)
    } else {
        TEXT
    };
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_string(), FontId::proportional(font_size), fg);
    let (rect, _) = ui.allocate_exact_size(galley.size() + pad * 2.0, Sense::hover());
    let painter = ui.painter_at(rect);
    let (fill, stroke) = if active {
        (color, color)
    } else {
        (CARD_HI, CARD_BORDER)
    };
    painter.rect(
        rect,
        CornerRadius::same(7),
        fill,
        Stroke::new(1.0, stroke),
        StrokeKind::Inside,
    );
    let pos = rect.center() - galley.size() / 2.0;
    painter.galley(pos, galley, fg);
}

fn cheat_row(ui: &mut egui::Ui, key: &str, action: &str) {
    ui.label(RichText::new(key).size(12.5).strong().color(ACCENT));
    ui.label(RichText::new(action).size(12.5).color(TEXT));
    ui.end_row();
}
