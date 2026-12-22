use super::*;
use crate::body::{Body, Change, ContactRequest, balance, mass};

pub(super) struct Panel {
    pub visible: bool,
    pub overlay: bool,
    stamp: Option<(u64, Option<usize>, u64)>,
    setup: Option<Body>,
    tab: usize,
    contact: ContactRequest,
    placement: usize,
    point: Vec3,
    normal: Vec3,
    share: f32,
    world: bool,
    goal: glam::Vec2,
    item: Option<usize>,
    kg: f32,
    center: Vec3,
    joint: usize,
    message: String,
    error: bool,
}
impl Default for Panel {
    fn default() -> Self {
        Self {
            visible: false,
            overlay: true,
            stamp: None,
            setup: None,
            tab: 0,
            contact: Default::default(),
            placement: 0,
            point: Vec3::ZERO,
            normal: Vec3::Y,
            share: 0.5,
            world: false,
            goal: glam::Vec2::ZERO,
            item: None,
            kg: 1.,
            center: Vec3::ZERO,
            joint: 0,
            message: String::new(),
            error: false,
        }
    }
}
fn xyz(ui: &mut egui::Ui, label: &str, v: &mut Vec3) {
    ui.horizontal_wrapped(|ui| {
        ui.label(label);
        for (i, axis) in ["X ", "Y ", "Z "].iter().enumerate() {
            ui.add(
                egui::DragValue::new(&mut v[i])
                    .prefix(*axis)
                    .speed(0.005)
                    .max_decimals(4),
            );
        }
    });
}
fn name(rig: &Rig, i: usize) -> String {
    rig.nodes
        .get(i)
        .map(|n| n.name.clone())
        .unwrap_or_else(|| "—".into())
}
fn choose(
    ui: &mut egui::Ui,
    rig: &Rig,
    label: &str,
    id: &mut usize,
    values: impl Iterator<Item = usize>,
) -> bool {
    let before = *id;
    egui::ComboBox::from_label(label)
        .selected_text(name(rig, *id))
        .show_ui(ui, |ui| {
            for i in values {
                ui.selectable_value(id, i, name(rig, i));
            }
        });
    before != *id
}
impl Panel {
    fn reload(&mut self, p: &Project, rig: &Rig) {
        let stamp = (p.source, p.clip_id, p.revision);
        if self.stamp == Some(stamp) {
            return;
        }
        let changed = self.stamp.is_none_or(|s| (s.0, s.1) != (stamp.0, stamp.1));
        self.stamp = Some(stamp);
        self.setup = p.body_config();
        if changed {
            self.contact = ContactRequest {
                node_id: p
                    .content
                    .chains
                    .iter()
                    .find(|c| c.enabled && rig.nodes[c.tip_id].name.ends_with("Foot"))
                    .or_else(|| p.content.chains.iter().find(|c| c.enabled))
                    .map_or(0, |c| c.tip_id),
                to_seconds: p.duration(),
                ..Default::default()
            };
            self.contact.support = name(rig, self.contact.node_id).ends_with("Foot");
            self.item = None;
            self.joint = self.setup.as_ref().map_or(0, |b| b.pelvis);
            self.message.clear();
            self.placement = 0;
        }
        if self.item.is_some_and(|i| i >= p.content.props.len()) {
            self.item = None;
        }
        self.mass_input(p, rig);
    }
    fn mass_input(&mut self, p: &Project, rig: &Rig) {
        if let Some(i) = self.item {
            self.kg = p.content.props[i].mass_kg;
            self.center = p.content.props[i].mass_center;
        } else if self.joint < rig.nodes.len() {
            self.kg = mass(rig, &p.content, self.joint);
        }
    }
    fn settings(&mut self, ui: &mut egui::Ui, p: &Project, rig: &Rig) -> Option<Change> {
        let valid = |i: &usize| {
            rig.nodes[*i].joint && !p.content.chains.iter().any(|c| c.joints().contains(i))
        };
        let Some(first) = rig.order.iter().copied().find(valid) else {
            ui.label("Выберите риг с тазом вне цепочек IK");
            return None;
        };
        let cfg = self.setup.get_or_insert_with(|| Body {
            enabled: false,
            pelvis: first,
            spine: None,
            travel_m: 0.25,
            lean_deg: 25.,
            contacts: vec![],
            shifts: vec![],
        });
        if !p.content.chains.iter().any(|c| c.enabled) {
            ui.label("Для Full Body IK сначала создайте цепочки рук или ног в IK. У R15 они уже настроены.");
            return None;
        }
        if choose(
            ui,
            rig,
            "Таз",
            &mut cfg.pelvis,
            rig.order.iter().copied().filter(valid),
        ) {
            cfg.spine = None;
        }
        egui::ComboBox::from_label("Корпус")
            .selected_text(cfg.spine.map_or("Без наклона".into(), |i| name(rig, i)))
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut cfg.spine, None, "Без наклона");
                for i in rig
                    .order
                    .iter()
                    .copied()
                    .filter(valid)
                    .filter(|&i| i != cfg.pelvis && crate::body::ancestor(rig, cfg.pelvis, i))
                {
                    ui.selectable_value(&mut cfg.spine, Some(i), name(rig, i));
                }
            });
        ui.add(
            egui::Slider::new(&mut cfg.travel_m, 0.0..=2.)
                .text("Ход таза, м")
                .clamping(egui::SliderClamping::Edits),
        );
        ui.add(egui::Slider::new(&mut cfg.lean_deg, 0.0..=85.).text("Наклон, °"));
        let set = |enabled| Change::Setup {
            enabled,
            pelvis: Some(cfg.pelvis),
            spine: Some(cfg.spine),
            travel: Some(cfg.travel_m),
            lean: Some(cfg.lean_deg),
        };
        if ui
            .add(primary(if cfg.enabled {
                "Применить настройки"
            } else {
                "Включить Full Body IK"
            }))
            .clicked()
        {
            return Some(set(true));
        }
        if cfg.enabled && ui.button("Отключить, сохранив ключи").clicked() {
            return Some(set(false));
        }
        ui.weak("Перетаскивайте кисть в режиме «Экшн-фигурка». Чтобы стопы сохраняли положение и поворот, задайте опоры во вкладке «Контакты».");
        None
    }

    fn pins(
        &mut self,
        ui: &mut egui::Ui,
        p: &Project,
        rig: &Rig,
        cfg: &Body,
        selected: Option<usize>,
    ) -> Option<Change> {
        let req = &mut self.contact;
        let tips = || {
            p.content
                .chains
                .iter()
                .filter(|c| c.enabled)
                .map(|c| c.tip_id)
        };
        let mut changed = choose(ui, rig, "Конец цепочки", &mut req.node_id, tips());
        if let Some(i) = selected.filter(|i| tips().any(|t| *i == t))
            && ui.small_button("Из выделения").clicked()
        {
            req.node_id = i;
            changed = true;
        }
        if changed {
            req.support = name(rig, req.node_id).ends_with("Foot");
        }
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut req.support, "Опора стопы");
            if !req.support {
                ui.checkbox(req.lock_rotation.get_or_insert(true), "Фиксировать поворот");
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.add(
                egui::DragValue::new(&mut req.from_seconds)
                    .range(0.0..=p.duration())
                    .speed(0.01)
                    .prefix("С ")
                    .suffix(" с"),
            );
            ui.add(
                egui::DragValue::new(&mut req.to_seconds)
                    .range(0.0..=p.duration())
                    .speed(0.01)
                    .prefix("До ")
                    .suffix(" с"),
            );
            if ui.small_button("Весь клип").clicked() {
                req.from_seconds = 0.;
                req.to_seconds = p.duration();
            }
            if ui.small_button("С курсора").clicked() {
                req.from_seconds = p.time;
            }
        });
        ui.add(
            egui::DragValue::new(&mut req.ramp_seconds)
                .speed(0.01)
                .range(0.0..=p.duration())
                .prefix("Вход и выход ")
                .suffix(" с"),
        );
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.placement, 0, "На месте");
            ui.selectable_value(&mut self.placement, 1, "Точка");
            ui.selectable_value(&mut self.placement, 2, "Плоскость");
        });
        if self.placement > 0 {
            xyz(ui, "Мир, м", &mut self.point);
            xyz(ui, "Нормаль", &mut self.normal);
            ui.weak("Для стопы точка задаёт центр подошвы. Для кисти — положение сустава.");
        }
        if ui.add(primary("Закрепить контакт")).clicked() {
            let mut pin = req.clone();
            pin.point_m = (self.placement > 0).then_some(self.point);
            pin.normal = (self.placement > 0).then_some(self.normal);
            pin.project_to_plane = self.placement == 2;
            if pin.support {
                pin.lock_rotation = Some(true);
            }
            return Some(Change::Contact(pin));
        }
        ui.separator();
        for c in &cfg.contacts {
            let mut remove = false;
            ui.horizontal_wrapped(|ui| {
                if ui
                    .selectable_label(
                        c.node_id == req.node_id,
                        format!(
                            "{}  {:.2}–{:.2} с",
                            name(rig, c.node_id),
                            c.from_seconds,
                            c.to_seconds
                        ),
                    )
                    .clicked()
                {
                    req.node_id = c.node_id;
                    req.support = c.support;
                    req.lock_rotation = Some(c.rotation.is_some());
                    req.from_seconds = c.from_seconds;
                    req.to_seconds = c.to_seconds;
                    req.ramp_seconds = c.ramp_seconds;
                    self.placement = 1;
                    self.point = c.point_m;
                    self.normal = c.normal;
                }
                remove = ui.small_button("Убрать").clicked();
            });
            if remove {
                return Some(Change::Contact(ContactRequest {
                    node_id: c.node_id,
                    from_seconds: c.from_seconds,
                    remove: true,
                    ..Default::default()
                }));
            }
        }
        None
    }

    fn weights(
        &mut self,
        ui: &mut egui::Ui,
        p: &Project,
        rig: &Rig,
        cfg: &Body,
        seek: &mut Option<f32>,
    ) -> Option<Change> {
        let mut supports: Vec<_> = cfg
            .contacts
            .iter()
            .filter(|c| c.support && p.time >= c.from_seconds && p.time <= c.to_seconds)
            .collect();
        supports.sort_by(|a, b| a.point_m.x.total_cmp(&b.point_m.x));
        ui.label(format!("Цель центра массы  ·  {:.3} с", p.time));
        ui.checkbox(&mut self.world, "Мировые координаты XZ");
        let mut enabled = true;
        let mut pair = None;
        if self.world {
            ui.horizontal(|ui| {
                ui.add(
                    egui::DragValue::new(&mut self.goal.x)
                        .speed(0.005)
                        .prefix("X ")
                        .suffix(" м"),
                );
                ui.add(
                    egui::DragValue::new(&mut self.goal.y)
                        .speed(0.005)
                        .prefix("Z ")
                        .suffix(" м"),
                );
            });
        } else if supports.len() == 2 {
            let ids = [supports[0].node_id, supports[1].node_id];
            ui.label(format!("{}   →   {}", name(rig, ids[0]), name(rig, ids[1])));
            ui.add(
                egui::Slider::new(&mut self.share, 0.0..=1.)
                    .fixed_decimals(2)
                    .text("Доля пути"),
            );
            pair = Some(ids);
        } else {
            ui.label("Нужны две опоры в текущий момент. Или задайте XZ.");
            enabled = false;
        }
        if ui
            .add_enabled(enabled, primary("Записать перенос веса"))
            .clicked()
        {
            return Some(Change::Shift {
                time: p.time,
                point: self.world.then_some(self.goal),
                between: pair,
                fraction: pair.map(|_| self.share),
                remove: false,
            });
        }
        for k in &cfg.shifts {
            let mut remove = false;
            ui.horizontal(|ui| {
                if ui.button(format!("{:.3} с", k.time_seconds)).clicked() {
                    *seek = Some(k.time_seconds);
                    self.goal = k.target_xz_m;
                    self.world = true;
                }
                ui.label(format!(
                    "X {:.3}  Z {:.3}",
                    k.target_xz_m.x, k.target_xz_m.y
                ));
                remove = ui.small_button("Убрать").clicked();
            });
            if remove {
                return Some(Change::Shift {
                    time: k.time_seconds,
                    point: None,
                    between: None,
                    fraction: None,
                    remove: true,
                });
            }
        }
        None
    }
    fn masses(&mut self, ui: &mut egui::Ui, p: &Project, rig: &Rig) -> Option<Change> {
        let old = self.item;
        egui::ComboBox::from_label("Масса")
            .selected_text(
                self.item
                    .map_or("Кость".to_owned(), |i| p.content.props[i].name.clone()),
            )
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.item, None, "Кость");
                for (i, v) in p.content.props.iter().enumerate() {
                    ui.selectable_value(&mut self.item, Some(i), format!("{} · {}", i, v.name));
                }
            });
        if (self.item.is_none()
            && choose(
                ui,
                rig,
                "Сустав",
                &mut self.joint,
                rig.order.iter().copied().filter(|&i| rig.nodes[i].joint),
            ))
            || old != self.item
        {
            self.mass_input(p, rig);
        }
        ui.add(
            egui::DragValue::new(&mut self.kg)
                .speed(0.05)
                .range(0.0..=100000.)
                .suffix(" кг"),
        );
        if self.item.is_some() {
            xyz(ui, "Локальный центр, м", &mut self.center);
        }
        ui.weak("Массы применяются ко всем клипам проекта.");
        ui.add(primary("Применить массу"))
            .clicked()
            .then_some(Change::Mass {
                node: self.item.is_none().then_some(self.joint),
                prop: self.item,
                kg: self.kg,
                center: self.item.map(|_| self.center),
            })
    }
}
impl Viewer {
    pub(super) fn mechanics_panel(&mut self, ctx: &egui::Context) {
        if !self.mechanics.visible || self.blocked() {
            return;
        }
        let shared = self.project.clone();
        let p = shared.read().unwrap();
        let Some(rig) = p.rig.as_deref() else { return };
        let panel = &mut self.mechanics;
        panel.reload(&p, rig);
        let stamp = (p.source, p.clip_id, p.revision);
        let mut change = None;
        let mut seek = None;
        let mut open = true;
        let blocked = p.has_window_preview() || p.has_pose_overrides() || self.figure.active();
        egui::Window::new("Механика тела")
            .open(&mut open)
            .default_width(395.)
            .default_height(485.)
            .max_height(ctx.screen_rect().height() * 0.85)
            .vscroll(true)
            .show(ctx, |ui| {
                if p.clip_id.is_none() {
                    ui.label("Выберите клип");
                    return;
                }
                let cfg = panel.setup.clone().filter(|b| b.enabled);
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(
                        if cfg.is_some() { ACCENT } else { MUTED },
                        if cfg.is_some() {
                            "Full Body IK · вкл"
                        } else {
                            "Full Body IK · выкл"
                        },
                    );
                    ui.checkbox(&mut panel.overlay, "Центр массы и опоры");
                });
                if let Ok(b) = p.balance(p.time) {
                    ui.label(format!(
                        "{:.2} кг   ·   X {:.3}   Y {:.3}   Z {:.3} м",
                        b.mass_kg, b.center_m.x, b.center_m.y, b.center_m.z
                    ));
                    ui.horizontal_wrapped(|ui| {
                        if let Some(m) = b.margin_m {
                            ui.colored_label(
                                if m < 0. { Color32::LIGHT_RED } else { ACCENT },
                                format!("Запас опоры {:.1} см", 100. * m),
                            );
                        } else {
                            ui.weak("Нет подтверждённой опоры");
                        }
                        if let Some(e) = b.target_error_m {
                            ui.label(format!("До цели {:.2} мм", 1000. * e));
                        }
                    });
                    for v in b.contacts {
                        let deg = v.rotation_error_deg.unwrap_or_default();
                        ui.colored_label(
                            if v.residual_m > 0.005 || deg > 1. {
                                Color32::LIGHT_RED
                            } else {
                                MUTED
                            },
                            format!(
                                "{}   {:.2} мм   {:.2}°",
                                name(rig, v.node_id),
                                v.residual_m * 1000.,
                                deg
                            ),
                        );
                    }
                }
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    for (i, title) in ["Тело", "Контакты", "Перенос веса", "Массы"]
                        .iter()
                        .enumerate()
                    {
                        ui.selectable_value(&mut panel.tab, i, *title);
                    }
                });
                if blocked {
                    ui.label("Завершите съёмку или примените правки позы.");
                }
                ui.add_enabled_ui(!blocked, |ui| {
                    change = match panel.tab {
                        0 => panel.settings(ui, &p, rig),
                        3 => panel.masses(ui, &p, rig),
                        _ => {
                            if let Some(cfg) = cfg {
                                if panel.tab == 1 {
                                    panel.pins(ui, &p, rig, &cfg, self.selected)
                                } else {
                                    panel.weights(ui, &p, rig, &cfg, &mut seek)
                                }
                            } else {
                                ui.label("Сначала включите Full Body IK на вкладке «Тело».");
                                None
                            }
                        }
                    };
                });
                if !panel.message.is_empty() {
                    ui.colored_label(
                        if panel.error {
                            Color32::LIGHT_RED
                        } else {
                            ACCENT
                        },
                        &panel.message,
                    );
                }
            });
        panel.visible = open;
        drop(p);
        if change.is_none() && seek.is_none() {
            return;
        }
        let mut p = shared.write().unwrap();
        if stamp != (p.source, p.clip_id, p.revision) {
            panel.message = "Проект изменён. Повторите действие.".into();
            panel.error = true;
            return;
        }
        let result = if let Some(t) = seek {
            p.set_view(stamp.1, t)
        } else {
            p.change_body(stamp.2, change.unwrap())
        };
        panel.error = result.is_err();
        panel.message = result.map_or_else(|e| e.to_string(), |_| "Готово".into());
        ctx.request_repaint();
    }
    pub(super) fn draw_balance(
        &self,
        painter: &egui::Painter,
        projection: &Projection,
        p: &Project,
        rig: &Rig,
        pose: &Pose,
    ) {
        if !self.mechanics.visible || !self.mechanics.overlay {
            return;
        }
        let b = balance(rig, &p.content, p.clip_id, p.time, pose);
        b.lines(|a, b, color, r| {
            let c = Color32::from_rgb(color[0], color[1], color[2]);
            if a == b {
                painter.circle_filled(projection.point(a), r as f32 + 1., c);
            } else {
                painter.line_segment(
                    [projection.point(a), projection.point(b)],
                    Stroke::new(1.6_f32, c),
                );
            }
        });
    }
}
