use super::*;
use crate::{
    combat::{Attack, Event, Report, Target},
    graph::Channel,
    secondary::{Motion, Settings},
};
use std::sync::mpsc::{Receiver, TryRecvError};

enum Output {
    Motion(Motion),
    Sweep(Report),
}
#[derive(Default)]
pub(super) struct Panel {
    pub visible: bool,
    combat: bool,
    source: Option<(u64, usize)>,
    revision: u64,
    settings: Option<Settings>,
    track: Option<Attack>,
    original: Option<Attack>,
    pending: Option<Receiver<anyhow::Result<Output>>>,
    pub(super) motion: Option<Motion>,
    pub(super) report: Option<Report>,
    note: String,
    error: bool,
    label: String,
    confirm: bool,
    pick: usize,
}
#[derive(Clone, Copy)]
enum Action {
    Preview,
    Apply,
    Scan,
    Save,
    Clear,
    Seek(f32),
}
fn number(ui: &mut egui::Ui, value: &mut f32, lo: f32, hi: f32, step: f64) {
    ui.add(
        egui::DragValue::new(value)
            .speed(step)
            .range(lo..=hi)
            .max_decimals(5),
    );
}
fn vector(ui: &mut egui::Ui, label: &str, v: &mut Vec3, bound: f32) {
    ui.horizontal_wrapped(|ui| {
        ui.label(label);
        for (i, name) in ["X", "Y", "Z"].iter().enumerate() {
            ui.colored_label(AXES[i], *name);
            number(ui, &mut v[i], -bound, bound, 0.005);
        }
    });
}
fn joint(ui: &mut egui::Ui, label: &str, rig: &Rig, id: &mut usize) {
    egui::ComboBox::from_label(label)
        .selected_text(&rig.nodes[*id].name)
        .show_ui(ui, |ui| {
            for &i in &rig.order {
                if rig.nodes[i].joint {
                    ui.selectable_value(id, i, &rig.nodes[i].name);
                }
            }
        });
}
fn at(ui: &mut egui::Ui, t: f32, action: &mut Option<Action>) {
    if ui
        .small_button("→")
        .on_hover_text("Перейти к моменту")
        .clicked()
    {
        *action = Some(Action::Seek(t));
    }
}
fn settings(
    ui: &mut egui::Ui,
    p: &Project,
    rig: &Rig,
    panel: &mut Panel,
    selected: Option<usize>,
    action: &mut Option<Action>,
) {
    let s = panel.settings.as_mut().unwrap();
    ui.horizontal_wrapped(|ui| {
        joint(ui, "Источник", rig, &mut s.driver_id);
        if ui.button("Из сцены").clicked()
            && let Some(id) = selected
        {
            s.driver_id = id;
        }
        if ui.button("Сбросить").clicked() {
            *s = Settings::preset(s.driver_id, p.duration());
            panel.pick = s.driver_id;
        }
    });
    ui.horizontal_wrapped(|ui| {
        if ui
            .selectable_value(&mut s.channel, Channel::Rotation, "Поворот · °")
            .changed()
        {
            s.limit = 12.;
        }
        if ui
            .selectable_value(&mut s.channel, Channel::IkTarget, "Цель IK · м")
            .changed()
        {
            s.limit = 0.05;
        }
        ui.label("Предел");
        number(
            ui,
            &mut s.limit,
            0.0001,
            if s.channel == Channel::Rotation {
                180.
            } else {
                10.
            },
            if s.channel == Channel::Rotation {
                0.1
            } else {
                0.001
            },
        );
    });
    ui.horizontal_wrapped(|ui| {
        joint(ui, "Получатель", rig, &mut panel.pick);
        if ui.button("+ В цепочку").clicked() && !s.node_ids.contains(&panel.pick) {
            s.node_ids.push(panel.pick);
        }
        if ui.button("Только источник").clicked() {
            s.node_ids = vec![s.driver_id];
        }
    });
    ui.horizontal_wrapped(|ui| {
        let mut remove = None;
        for (i, &id) in s.node_ids.iter().enumerate() {
            let delay = s.delay_ms + i as f32 * s.stagger_ms;
            if ui
                .small_button(format!("{}  {delay:.0} мс ×", rig.nodes[id].name))
                .clicked()
            {
                remove = Some(i);
            }
        }
        if let Some(i) = remove {
            s.node_ids.remove(i);
        }
    });
    vector(ui, "Оси", &mut s.axes, 1.);
    let d = p.duration();
    ui.horizontal_wrapped(|ui| {
        ui.label("От");
        number(ui, &mut s.from_seconds, 0., d, 0.005);
        ui.label("До");
        number(ui, &mut s.to_seconds, 0., d, 0.005);
        ui.label("Гц");
        ui.add(egui::DragValue::new(&mut s.fps).range(1..=240));
        if ui.button("Весь клип").clicked() {
            s.from_seconds = 0.;
            s.to_seconds = d;
        }
    });
    egui::Grid::new("spring")
        .num_columns(4)
        .spacing([12., 6.])
        .show(ui, |ui| {
            for ((a, val, max, step), (b, val2, max2, step2)) in [
                (
                    ("Задержка · мс", &mut s.delay_ms, 5000., 1.),
                    ("Шаг цепи · мс", &mut s.stagger_ms, 1000., 1.),
                ),
                (
                    ("Инерция", &mut s.inertia, 2., 0.01),
                    ("Ослабление", &mut s.falloff, 1., 0.01),
                ),
                (
                    ("Пружина · Гц", &mut s.frequency_hz, 30., 0.05),
                    ("Затухание", &mut s.damping, 2., 0.01),
                ),
                (
                    ("Отпускание · с", &mut s.release_seconds, d, 0.005),
                    ("Доведение", &mut s.follow_through, 2., 0.01),
                ),
            ] {
                ui.label(a);
                number(ui, val, 0., max, step);
                ui.label(b);
                number(ui, val2, 0., max2, step2);
                ui.end_row();
            }
        });
    ui.horizontal_wrapped(|ui| {
        ui.label("Сведение краёв · мс");
        number(ui, &mut s.fade_ms, 0.001_f32.min(d * 500.), d * 500., 1.);
        if ui.button("Отпустить здесь").clicked() {
            s.release_seconds = p.time;
        }
    });
    if let Some(a) = p.attack()
        && !a.events.is_empty()
    {
        ui.horizontal_wrapped(|ui| {
            ui.label("Взять время события");
            for e in &a.events {
                if ui.small_button(&e.name).clicked() {
                    s.release_seconds = e.time_seconds;
                }
            }
        });
    }
    if panel
        .motion
        .as_ref()
        .is_some_and(|r| r.settings != *s || r.revision != p.revision)
    {
        panel.motion = None;
    }
    ui.horizontal_wrapped(|ui| {
        if ui.button("Рассчитать отклик").clicked() {
            *action = Some(Action::Preview);
        }
        ui.add(egui::TextEdit::singleline(&mut panel.label).desired_width(150.));
        if ui
            .add_enabled(panel.motion.is_some(), primary("Добавить слоем"))
            .clicked()
        {
            *action = Some(Action::Apply);
        }
    });
    if let Some(m) = &panel.motion {
        for row in &m.responses {
            ui.horizontal_wrapped(|ui| {
                ui.label(format!(
                    "{}   ·   пик {:.4} при {:.3} с   ·   срезано {}",
                    rig.nodes[row.node_id].name, row.peak, row.peak_seconds, row.limited_samples
                ));
                at(ui, row.peak_seconds, action);
            });
        }
        let (res, paint) =
            ui.allocate_painter(Vec2::new(ui.available_width(), 90.), Sense::click());
        let r = res.rect;
        paint.rect_filled(r, 3., VIEWPORT);
        let x =
            |t: f32| r.left() + r.width() * (t - s.from_seconds) / (s.to_seconds - s.from_seconds);
        paint.hline(r.x_range(), r.center().y, Stroke::new(1_f32, LINE));
        for (i, row) in m.responses.iter().enumerate() {
            let points = m
                .times_seconds
                .iter()
                .zip(&row.offsets)
                .map(|(&t, v)| pos2(x(t), r.bottom() - v.length() / s.limit * r.height()))
                .collect::<Vec<_>>();
            paint.add(egui::Shape::line(
                points,
                Stroke::new(1.6_f32, [ACCENT, GOLD, AXES[2]][i % 3]),
            ));
        }
        paint.vline(x(s.release_seconds), r.y_range(), Stroke::new(1_f32, INK));
        if res.clicked()
            && let Some(q) = res.interact_pointer_pos()
        {
            *action = Some(Action::Seek(
                s.from_seconds + (q.x - r.left()) / r.width() * (s.to_seconds - s.from_seconds),
            ));
        }
    } else {
        ui.weak("Рассчитайте величину поправки до применения. Порядок костей задаёт задержку. Результат можно изменить в «Графиках».");
    }
}

fn combat(
    ui: &mut egui::Ui,
    p: &Project,
    rig: &Rig,
    panel: &mut Panel,
    pick: Option<usize>,
    fps: u32,
    action: &mut Option<Action>,
) {
    let a = panel.track.as_mut().unwrap();
    ui.horizontal_wrapped(|ui| {
        if ui.add(primary("Сохранить разметку")).clicked() {
            *action = Some(Action::Save);
        }
        if ui.button("Проверить взмах").clicked() {
            *action = Some(Action::Scan);
        }
        if ui.button("Вернуть").clicked() {
            *a = p.attack().cloned().unwrap_or_else(|| Attack::preset(p));
        }
        if p.attack().is_some()
            && ui
                .button(if panel.confirm {
                    "Подтвердить удаление"
                } else {
                    "Удалить разметку"
                })
                .clicked()
        {
            if panel.confirm {
                *action = Some(Action::Clear);
            } else {
                panel.confirm = true;
            }
        }
    });
    if p.attack() != Some(a) {
        ui.colored_label(GOLD, "Черновик · сохраните разметку перед сменой клипа");
    }
    if let Some(r) = &panel.report {
        ui.horizontal(|ui| {
            ui.colored_label(
                ACCENT,
                format!(
                    "Пик острия {:.2} м/с  ·  {:.3} с",
                    r.peak_tip_m_s, r.peak_seconds
                ),
            );
            at(ui, r.peak_seconds, action);
        });
        ui.weak("Гарда · голубой     Остриё · золотой     Активный участок · бирюзовый");
        for h in &r.hits {
            if ui
                .button(format!(
                    "{}   {:.4} – {:.4} с   →",
                    h.target, h.first_seconds, h.last_seconds
                ))
                .clicked()
            {
                *action = Some(Action::Seek(h.first_seconds));
            }
        }
        for (i, target) in a.targets.iter().enumerate() {
            if !r.hits.iter().any(|h| h.target_index == i) {
                ui.label(format!("{} · промах", target.name));
            }
        }
    }
    let d = p.duration();
    ui.horizontal_wrapped(|ui| {
        for (label, t) in [
            ("Замах", &mut a.start),
            ("Удар", &mut a.active_start),
            ("Выход", &mut a.active_end),
            ("Конец", &mut a.end),
        ] {
            ui.push_id(label, |ui| {
                ui.label(label);
                number(ui, t, 0., d, 0.005);
                at(ui, *t, action);
            });
        }
    });
    ui.checkbox(&mut a.markers_only, "Только события · без попаданий");
    for (i, [a, b]) in a.extra_windows.iter_mut().enumerate() {
        ui.horizontal_wrapped(|ui| {
            ui.label(format!("Удар {}", i + 2));
            number(ui, a, 0., d, 0.005);
            at(ui, *a, action);
            number(ui, b, 0., d, 0.005);
            at(ui, *b, action);
        });
    }
    ui.horizontal_wrapped(|ui| {
        ui.strong("События");
        if ui.small_button("+ В текущий момент").clicked() {
            a.events.push(Event {
                name: "Event".into(),
                time_seconds: p.time,
            });
        }
    });
    let mut remove = None;
    for (i, e) in a.events.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut e.name).desired_width(155.));
            number(ui, &mut e.time_seconds, 0., d, 0.005);
            ui.weak(format!(
                "{:.1} к. при {fps} FPS",
                e.time_seconds * fps as f32
            ));
            at(ui, e.time_seconds, action);
            if ui.small_button("×").clicked() {
                remove = Some(i);
            }
        });
    }
    if let Some(i) = remove {
        a.events.remove(i);
    }
    ui.separator();
    ui.horizontal_wrapped(|ui| {
        egui::ComboBox::from_label("Оружие")
            .selected_text(
                a.prop_id
                    .and_then(|i| p.content.props.get(i))
                    .map_or("Нет", |v| v.name.as_str()),
            )
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut a.prop_id, None, "Нет");
                for (i, v) in p.content.props.iter().enumerate() {
                    ui.selectable_value(&mut a.prop_id, Some(i), format!("{} · {i}", v.name));
                }
            });
        ui.label("Радиус · м");
        number(ui, &mut a.radius_m, 0., 100., 0.001);
    });
    ui.collapsing(
        "Точки в координатах оружия · м",
        |ui| {
            vector(ui, "Гарда", &mut a.guard_m, 1000.);
            vector(ui, "Остриё", &mut a.tip_m, 1000.);
        },
    );
    ui.horizontal_wrapped(|ui| {
        ui.strong("Мишени");
        if ui.button("+ У клинка").clicked() {
            if let Ok(blade) = p.pose(p.clip_id, p.time).and_then(|pose| a.blade(p, &pose)) {
                a.targets.push(Target {
                    name: format!("Цель {}", a.targets.len() + 1),
                    node_id: None,
                    center_m: blade[0].lerp(blade[1], 0.8),
                    radius_m: 0.07,
                });
            } else {
                panel.note = "Выберите прикреплённое оружие".into();
                panel.error = true;
            }
        }
        if ui
            .add_enabled(pick.is_some(), egui::Button::new("+ На выбранной кости"))
            .clicked()
            && let Some(i) = pick
        {
            a.targets.push(Target {
                name: rig.nodes[i].name.clone(),
                node_id: Some(i),
                center_m: Vec3::ZERO,
                radius_m: 0.1,
            });
        }
    });
    let mut del = None;
    for (i, v) in a.targets.iter_mut().enumerate() {
        ui.horizontal_wrapped(|ui| {
            ui.add(egui::TextEdit::singleline(&mut v.name).desired_width(135.));
            ui.label("Радиус · м");
            number(ui, &mut v.radius_m, 0.0001, 100., 0.002);
            if ui.small_button("Убрать").clicked() {
                del = Some(i);
            }
        });
        vector(
            ui,
            v.node_id.map_or("Мир · м", |j| &rig.nodes[j].name),
            &mut v.center_m,
            100000.,
        );
    }
    if let Some(i) = del {
        a.targets.remove(i);
    }
    if panel
        .report
        .as_ref()
        .is_some_and(|r| r.attack != *a || r.revision != p.revision)
    {
        panel.report = None;
    }
}
impl Panel {
    fn refresh(&mut self, p: &Project, clip: usize, driver: usize) {
        if self.source != Some((p.source, clip)) {
            *self = Self {
                visible: true,
                combat: self.combat,
                source: Some((p.source, clip)),
                settings: Some(Settings::preset(driver, p.duration())),
                pick: driver,
                label: "Вторичное движение".into(),
                ..Default::default()
            };
        }
        if self.revision != p.revision || self.track.is_none() {
            if self.original.as_ref() != p.attack() || self.track.is_none() {
                self.original = p.attack().cloned();
                self.track = Some(self.original.clone().unwrap_or_else(|| Attack::preset(p)));
            }
            self.revision = p.revision;
            self.motion = None;
            self.report = None;
            self.confirm = false;
        }
        if let Some(rx) = &self.pending {
            let answer = match rx.try_recv() {
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => Err(anyhow::anyhow!("Расчёт прерван")),
                Ok(v) => v,
            };
            self.pending = None;
            self.error = answer.is_err();
            self.note = match answer {
                Ok(Output::Motion(m)) if m.revision == p.revision => {
                    self.motion = Some(m);
                    "Предпросмотр поправок · исходная поза сохранена".into()
                }
                Ok(Output::Sweep(r)) if r.revision == p.revision => {
                    self.report = Some(r);
                    "Взмах проверен · 120 Гц".into()
                }
                Err(e) => e.to_string(),
                _ => "Клип изменился. Повторите расчёт.".into(),
            };
        }
    }
    pub(super) fn draw(&self, paint: &egui::Painter, pr: &Projection, p: &Project, pose: &Pose) {
        if !self.visible
            || !self.combat
            || self.source != p.clip_id.map(|id| (p.source, id))
            || self.revision != p.revision
        {
            return;
        }
        if let Some(a) = &self.track {
            for (index, t) in a.targets.iter().enumerate() {
                let hit = self.report.as_ref().is_some_and(|r| {
                    r.hits.iter().any(|h| {
                        h.target_index == index
                            && p.time >= h.first_seconds
                            && p.time <= h.last_seconds
                    })
                });
                paint.circle_stroke(
                    pr.point(t.center(pose)),
                    t.radius_m * pr.scale,
                    Stroke::new(2_f32, if hit { ACCENT } else { AXES[0] }),
                );
            }
            if let Ok([base, tip]) = a.blade(p, pose) {
                paint.line_segment([pr.point(base), pr.point(tip)], Stroke::new(2_f32, GOLD));
            }
        }
        if let Some(r) = &self.report {
            for pair in r.samples.windows(2) {
                paint.line_segment(
                    [pr.point(pair[0].tip_m), pr.point(pair[1].tip_m)],
                    Stroke::new(
                        2_f32,
                        if pair[0].phase == "active" {
                            ACCENT
                        } else {
                            GOLD
                        },
                    ),
                );
                paint.line_segment(
                    [pr.point(pair[0].guard_m), pr.point(pair[1].guard_m)],
                    Stroke::new(1_f32, AXES[2]),
                );
            }
            for h in &r.hits {
                paint.circle_filled(pr.point(h.point_m), 4., AXES[0]);
            }
        }
    }
}

impl Viewer {
    pub(super) fn dynamics_window(&mut self, ctx: &egui::Context) {
        if !self.dynamics.visible || self.blocked() {
            return;
        }
        let shared = self.project.clone();
        let p = shared.read().unwrap();
        let blocked = self.figure.active() || p.has_window_preview() || p.has_pose_overrides();
        let panel = &mut self.dynamics;
        let mut open = true;
        let mut action = None;
        let stamp = (p.source, p.clip_id, p.revision);
        egui::Window::new("Динамика движения")
            .open(&mut open)
            .default_width(505.)
            .default_height(650.)
            .max_height(ctx.screen_rect().height() * 0.86)
            .max_width(ctx.screen_rect().width() * 0.94)
            .vscroll(true)
            .show(ctx, |ui| {
                let (Some(clip), Some(rig)) = (p.clip_id, p.rig.as_ref()) else {
                    ui.label("Откройте клип");
                    return;
                };
                let valid = |i: &usize| rig.nodes.get(*i).is_some_and(|n| n.joint);
                let selected = self.selected.filter(valid);
                let Some(driver) = selected.or_else(|| rig.order.iter().copied().find(valid))
                else {
                    return;
                };
                if p.duration() <= 0. {
                    ui.label("Нужен клип ненулевой длины");
                    return;
                }
                panel.refresh(&p, clip, driver);
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut panel.combat, false, "Вторичное движение");
                    ui.selectable_value(&mut panel.combat, true, "Боевые тайминги");
                });
                if blocked {
                    ui.colored_label(GOLD, "Завершите запись или примените изменения позы");
                }
                if panel.pending.is_some() {
                    ui.spinner();
                    ui.label("Расчёт на копии проекта…");
                }
                if !panel.note.is_empty() {
                    ui.colored_label(if panel.error { AXES[0] } else { ACCENT }, &panel.note);
                }
                ui.separator();
                ui.add_enabled_ui(!blocked && panel.pending.is_none(), |ui| {
                    if panel.combat {
                        combat(ui, &p, rig, panel, selected, self.figure.fps, &mut action);
                    } else {
                        settings(ui, &p, rig, panel, selected, &mut action);
                    }
                });
            });
        panel.visible = open;
        if !open || blocked {
            return;
        }
        let Some(task) = action else {
            return;
        };
        drop(p);
        let mut p = shared.write().unwrap();
        let result = (|| -> anyhow::Result<String> {
            anyhow::ensure!(stamp == (p.source, p.clip_id, p.revision), "Клип изменился");
            let rev = p.revision;
            match task {
                Action::Seek(t) => {
                    let id = p.clip_id;
                    p.set_view(id, t)?;
                    self.figure.stop_frames();
                    return Ok(String::new());
                }
                Action::Preview | Action::Scan => {
                    let (tx, rx) = std::sync::mpsc::channel();
                    panel.pending = Some(rx);
                    let mut snap = p.scratch();
                    snap.revision = rev;
                    let ctx = ctx.clone();
                    let s = panel.settings.clone().unwrap();
                    let a = panel.track.clone().unwrap();
                    std::thread::spawn(move || {
                        let result = if matches!(task, Action::Scan) {
                            snap.weapon_report(a, 120).map(Output::Sweep)
                        } else {
                            snap.secondary_motion(s).map(Output::Motion)
                        };
                        let _ = tx.send(result);
                        ctx.request_repaint();
                    });
                    return Ok(String::new());
                }
                Action::Apply => {
                    p.add_secondary(panel.motion.as_ref().unwrap(), panel.label.clone())?;
                    self.graph = Default::default();
                    return Ok("Слой создан · проверьте результат в «Графиках»".into());
                }
                Action::Save => p.set_attack(rev, panel.track.clone())?,
                Action::Clear => p.set_attack(rev, None)?,
            }
            panel.track = None;
            Ok("Разметка обновлена".into())
        })();
        panel.error = result.is_err();
        panel.note = result.unwrap_or_else(|e| e.to_string());
        ctx.request_repaint();
    }
}
pub(super) fn strip(ui: &mut egui::Ui, p: &Project, time: &mut f32) {
    let d = p.duration();
    if let Some(seq) = p.clip_id.and_then(|id| p.content.sequences.get(&id)) {
        let (res, paint) =
            ui.allocate_painter(Vec2::new(ui.available_width(), 26.), Sense::click());
        let r = res.rect.shrink2(Vec2::new(7., 0.));
        let x = |t: f32| r.left() + r.width() * t / d;
        paint.rect_filled(res.rect, 3., VIEWPORT);
        for s in &seq.sections {
            for (k, (w, col, name)) in [(s.combo, ACCENT, "Комбо"), (s.cancel, GOLD, "Отмена")]
                .into_iter()
                .enumerate()
            {
                if let Some([a, b]) = w {
                    let y = r.top() + k as f32 * 13.;
                    let band = Rect::from_min_max(pos2(x(a), y), pos2(x(b), y + 13.));
                    paint.rect_filled(band, 1., col.gamma_multiply(0.3));
                    if band.width() > 48. {
                        paint.text(
                            band.center(),
                            egui::Align2::CENTER_CENTER,
                            name,
                            egui::FontId::proportional(11.),
                            col,
                        );
                    }
                }
            }
        }
        paint.vline(x(*time), r.y_range(), Stroke::new(1_f32, INK));
        if res.clicked()
            && let Some(q) = res.interact_pointer_pos()
        {
            *time = ((q.x - r.left()) / r.width()).clamp(0., 1.) * d;
        }
    }
    let Some(a) = p.attack() else {
        return;
    };
    let (res, paint) = ui.allocate_painter(Vec2::new(ui.available_width(), 22.), Sense::click());
    let r = res.rect.shrink2(Vec2::new(7., 0.));
    let x = |t: f32| r.left() + r.width() * t / d;
    paint.rect_filled(res.rect, 3., VIEWPORT);
    let mut bands = vec![(a.start, a.active_start, AXES[2], "Замах")];
    let mut end = a.active_start;
    for [from, to] in a.windows() {
        if from > end {
            bands.push((end, from, GOLD, "Переход"));
        }
        bands.push((from, to, ACCENT, "Удар"));
        end = to;
    }
    bands.push((end, a.end, GOLD, "Возврат"));
    if a.markers_only {
        bands = vec![(a.start, a.end, MUTED, "События")];
    }
    for (lo, hi, col, name) in bands {
        let band = Rect::from_min_max(pos2(x(lo), r.top()), pos2(x(hi), r.bottom()));
        paint.rect_filled(band, 2., col.gamma_multiply(0.22));
        if band.width() > 78. {
            paint.text(
                band.center(),
                egui::Align2::CENTER_CENTER,
                name,
                egui::FontId::proportional(12.),
                col,
            );
        }
    }
    for e in &a.events {
        paint.vline(x(e.time_seconds), r.y_range(), Stroke::new(2_f32, INK));
    }
    paint.circle_filled(pos2(x(*time), r.center().y), 3., GOLD);
    if let Some(q) = res.hover_pos() {
        let e = a
            .events
            .iter()
            .min_by(|a, b| {
                (x(a.time_seconds) - q.x)
                    .abs()
                    .total_cmp(&(x(b.time_seconds) - q.x).abs())
            })
            .filter(|e| (x(e.time_seconds) - q.x).abs() < 8.);
        let t = e.map_or_else(
            || ((q.x - r.left()) / r.width()).clamp(0., 1.) * d,
            |e| e.time_seconds,
        );
        if res.clicked() {
            *time = t;
        }
        res.on_hover_text(format!(
            "{} · {:.4} с",
            e.map_or(a.phase(t), |e| e.name.as_str()),
            t
        ));
    }
}
