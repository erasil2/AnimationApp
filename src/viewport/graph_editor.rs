use super::*;
use crate::graph::{ArcEdit, Blend, Channel, Curve, Key, Layer, LayerEdit, Mode, Sample};
use egui::{Align2, FontId};

const COLORS: [Color32; 3] = [
    Color32::from_rgb(255, 117, 120),
    Color32::from_rgb(104, 226, 167),
    Color32::from_rgb(100, 172, 255),
];
#[derive(Clone, Copy)]
enum Grip {
    Key(usize),
    Handle(usize, usize),
}
struct Drag {
    grip: Grip,
    curve: Curve,
    lo: f32,
    hi: f32,
}
#[derive(Default)]
pub(super) struct Panel {
    pub visible: bool,
    source: Option<(u64, usize)>,
    revision: u64,
    layer: Option<u64>,
    node: usize,
    channel: Channel,
    axis: usize,
    key: usize,
    tab: usize,
    drag: Option<Drag>,
    name: String,
    weight: f32,
    range: [f32; 2],
    bend: Vec3,
    handles: [f32; 2],
    replace: bool,
    cache: Option<(u64, usize, Vec<Sample>)>,
    worker: Option<PendingSamples>,
    notice: String,
    error: bool,
    trail: bool,
    confirm: bool,
}
struct PendingSamples {
    revision: u64,
    node: usize,
    rx: std::sync::mpsc::Receiver<anyhow::Result<Vec<Sample>>>,
}
enum Task {
    Edit(LayerEdit),
    Curve(u64, Curve),
    Arc(ArcEdit),
    Seek(f32),
    Bake(PathBuf),
}

fn modes(m: Mode) -> &'static str {
    match m {
        Mode::Linear => "Линейно",
        Mode::Hold => "Ступень",
        Mode::Smooth => "Плавно",
        Mode::EaseIn => "Разгон",
        Mode::EaseOut => "Торможение",
        Mode::Bezier => "Безье",
    }
}
fn kind(ch: Channel) -> &'static str {
    match ch {
        Channel::Translation => "Позиция",
        Channel::Rotation => "Поворот",
        Channel::IkTarget => "Цель IK",
        Channel::IkPole => "Сгиб IK",
    }
}
fn change(id: u64) -> LayerEdit {
    LayerEdit {
        layer_id: Some(id),
        ..Default::default()
    }
}
impl Panel {
    fn select(&mut self, l: &Layer) {
        self.layer = Some(l.layer_id);
        self.weight = l.weight;
        self.name = l.name.clone();
        self.key = 0;
        self.drag = None;
        self.confirm = false;
        self.replace = false;
        if let Some(c) = l.curves.first() {
            self.node = c.node_id;
            self.axis = c.axis;
            self.channel = c.channel;
        }
    }
    fn init(&mut self, p: &Project, clip: usize, selected: Option<usize>) {
        if self.source != Some((p.source, clip)) {
            *self = Self {
                visible: true,
                source: Some((p.source, clip)),
                range: [0., p.duration()],
                handles: [1. / 3., 2. / 3.],
                bend: Vec3::Y * 0.05,
                trail: true,
                ..Default::default()
            };
            self.node = selected
                .or_else(|| p.rig.as_ref()?.order.first().copied())
                .unwrap_or(0);
            if let Some(l) = p.stack().and_then(|s| s.layers.last()) {
                self.select(l);
            }
        }
        if self.revision != p.revision {
            self.drag = None;
            self.revision = p.revision;
            self.cache = None;
            let layers = p.stack().map(|s| s.layers.as_slice()).unwrap_or_default();
            if let Some(l) = layers.iter().find(|l| Some(l.layer_id) == self.layer) {
                self.name = l.name.clone();
                self.weight = l.weight;
            } else if let Some(l) = layers.last() {
                self.select(l)
            } else {
                self.layer = None;
            }
        }
    }
    fn layers(&mut self, ui: &mut egui::Ui, ls: &[Layer], action: &mut Option<Task>) {
        ui.horizontal_wrapped(|ui| {
            if ui.add(primary("+ Слой")).clicked() {
                *action = Some(Task::Edit(Default::default()));
            }
            for (i, l) in ls.iter().enumerate() {
                let label = format!(
                    "{} · {}{}",
                    i + 1,
                    l.name,
                    if l.muted {
                        "  ○"
                    } else if l.solo {
                        "  S"
                    } else {
                        ""
                    }
                );
                if ui
                    .selectable_label(self.layer == Some(l.layer_id), label)
                    .clicked()
                {
                    self.select(l);
                }
            }
        });
        let Some(i) = ls.iter().position(|l| Some(l.layer_id) == self.layer) else {
            return;
        };
        let l = &ls[i];
        let id = l.layer_id;
        ui.horizontal_wrapped(|ui| {
            if ui.selectable_label(l.locked, "Замок").clicked() {
                *action = Some(Task::Edit(LayerEdit {
                    locked: Some(!l.locked),
                    ..change(id)
                }));
            }
            ui.add_enabled_ui(!l.locked, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let rename = ui.add(
                        egui::TextEdit::singleline(&mut self.name)
                            .desired_width(105.)
                            .char_limit(96),
                    );
                    if rename.lost_focus() && self.name != l.name {
                        *action = Some(Task::Edit(LayerEdit {
                            name: Some(self.name.clone()),
                            ..change(id)
                        }));
                    }
                    if ui.selectable_label(!l.muted, "Виден").clicked() {
                        *action = Some(Task::Edit(LayerEdit {
                            muted: Some(!l.muted),
                            ..change(id)
                        }));
                    }
                    if ui.selectable_label(l.solo, "Соло").clicked() {
                        *action = Some(Task::Edit(LayerEdit {
                            solo: Some(!l.solo),
                            ..change(id)
                        }));
                    }
                    let mut blend = l.blend;
                    egui::ComboBox::from_id_salt("graph-blend")
                        .width(98.)
                        .selected_text(if l.blend == Blend::Additive {
                            "Добавить"
                        } else {
                            "Заменить"
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut blend, Blend::Additive, "Добавить");
                            ui.selectable_value(&mut blend, Blend::Override, "Заменить");
                        });
                    if blend != l.blend {
                        *action = Some(Task::Edit(LayerEdit {
                            blend: Some(blend),
                            ..change(id)
                        }));
                    }
                    let r = ui.add(egui::Slider::new(&mut self.weight, 0.0..=1.).text("Вес"));
                    if r.drag_stopped() || r.changed() && !r.dragged() {
                        *action = Some(Task::Edit(LayerEdit {
                            weight: Some(self.weight),
                            ..change(id)
                        }));
                    }
                });
            });
        });
        ui.add_enabled_ui(!l.locked, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.add_enabled(i > 0, egui::Button::new("Раньше")).clicked() {
                    *action = Some(Task::Edit(LayerEdit {
                        index: Some(i - 1),
                        ..change(id)
                    }));
                }
                if ui
                    .add_enabled(i + 1 < ls.len(), egui::Button::new("Позже"))
                    .clicked()
                {
                    *action = Some(Task::Edit(LayerEdit {
                        index: Some(i + 1),
                        ..change(id)
                    }));
                }
                if ui
                    .small_button("Копия")
                    .on_hover_text("Копия выключена до нажатия «Виден»")
                    .clicked()
                {
                    *action = Some(Task::Edit(LayerEdit {
                        duplicate: true,
                        ..change(id)
                    }));
                }
                if ui
                    .small_button(if self.confirm {
                        "Удалить слой?"
                    } else {
                        "Удалить"
                    })
                    .clicked()
                {
                    if self.confirm {
                        *action = Some(Task::Edit(LayerEdit {
                            remove: true,
                            ..change(id)
                        }));
                    }
                    self.confirm = !self.confirm;
                }
                ui.menu_button(
                    format!(
                        "Маска · {}",
                        if l.mask.is_empty() {
                            "все".to_owned()
                        } else {
                            l.mask.len().to_string()
                        }
                    ),
                    |ui| {
                        if ui.button("Все кости").clicked() {
                            *action = Some(Task::Edit(LayerEdit {
                                mask: Some(vec![]),
                                ..change(id)
                            }));
                            ui.close_menu();
                        }
                        if ui.button("Только выбранная").clicked() {
                            *action = Some(Task::Edit(LayerEdit {
                                mask: Some(vec![self.node]),
                                ..change(id)
                            }));
                            ui.close_menu();
                        }
                        if !l.mask.is_empty() {
                            let mut mask = l.mask.clone();
                            let has = mask.contains(&self.node);
                            if ui
                                .button(if has {
                                    "Исключить выбранную"
                                } else {
                                    "Добавить выбранную"
                                })
                                .clicked()
                            {
                                if has {
                                    mask.retain(|i| *i != self.node)
                                } else {
                                    mask.push(self.node);
                                }
                                *action = Some(Task::Edit(LayerEdit {
                                    mask: Some(mask),
                                    ..change(id)
                                }));
                                ui.close_menu();
                            }
                        }
                    },
                );
            });
        });
        if !l.mask.is_empty() && !l.mask.contains(&self.node) {
            ui.colored_label(GOLD, "Кость вне маски. Её кривые не влияют на позу.");
        }
    }
    fn select_channel(
        &mut self,
        ui: &mut egui::Ui,
        p: &Project,
        rig: &Rig,
        selected: Option<usize>,
        l: Option<&Layer>,
    ) {
        let old = (self.node, self.channel, self.axis);
        ui.horizontal_wrapped(|ui| {
            egui::ComboBox::from_id_salt("graph-joint")
                .selected_text(&rig.nodes[self.node].name)
                .show_ui(ui, |ui| {
                    for &i in rig.order.iter().filter(|&&i| rig.nodes[i].joint) {
                        ui.selectable_value(&mut self.node, i, &rig.nodes[i].name);
                    }
                });
            if let Some(i) = selected.filter(|&i| rig.nodes.get(i).is_some_and(|n| n.joint))
                && ui.small_button("Из сцены").clicked()
            {
                self.node = i;
            }
            let ik = p.content.chains.iter().any(|c| c.tip_id == self.node);
            if !ik && self.channel.ik() {
                self.channel = Channel::Translation;
            }
            egui::ComboBox::from_id_salt("graph-axis")
                .width(94.)
                .selected_text(kind(self.channel))
                .show_ui(ui, |ui| {
                    for k in [
                        Channel::Translation,
                        Channel::Rotation,
                        Channel::IkTarget,
                        Channel::IkPole,
                    ] {
                        if !k.ik() || ik {
                            ui.selectable_value(&mut self.channel, k, kind(k));
                        }
                    }
                });
            for (i, label) in ["X", "Y", "Z"].iter().enumerate() {
                ui.selectable_value(&mut self.axis, i, RichText::new(*label).color(COLORS[i]));
            }
            if let Some(l) = l {
                ui.menu_button(format!("Кривые · {}", l.curves.len()), |ui| {
                    for c in &l.curves {
                        if ui
                            .button(format!(
                                "{}  ·  {}  {}",
                                rig.nodes[c.node_id].name,
                                kind(c.channel),
                                ["X", "Y", "Z"][c.axis]
                            ))
                            .clicked()
                        {
                            self.node = c.node_id;
                            self.channel = c.channel;
                            self.axis = c.axis;
                            ui.close_menu();
                        }
                    }
                });
            }
        });
        if old != (self.node, self.channel, self.axis) {
            self.key = 0;
            self.drag = None;
            self.replace = false;
        }
    }
    fn draw_plot(
        &mut self,
        ui: &mut egui::Ui,
        p: &Project,
        curve: &Curve,
        editable: Option<u64>,
        action: &mut Option<Task>,
    ) {
        let metric = self.tab > 0;
        let values = |s: &Sample| match self.tab {
            1 => s.speed_m_s,
            2 => s.acceleration_m_s2.map(|v| v[self.axis]),
            _ => s.turn_deg_s,
        };
        let mut dots = Vec::new();
        if metric {
            if let Some((_, _, rows)) = &self.cache {
                dots.extend(
                    rows.iter()
                        .filter_map(|s| values(s).map(|v| (s.time_seconds, v))),
                );
            }
        } else {
            for k in &curve.keys {
                dots.push((k.time_seconds, k.value));
                if let Some(h) = k.handles {
                    dots.extend(h.map(|v| (k.time_seconds, v[1])));
                }
            }
        }
        let min = dots.iter().map(|p| p.1).reduce(f32::min).unwrap_or(0.);
        let max = dots.iter().map(|p| p.1).reduce(f32::max).unwrap_or(0.);
        let pad = ((max - min) * 0.18).max(if self.channel == Channel::Rotation {
            3.
        } else {
            0.025
        });
        let (lo, hi) = self
            .drag
            .as_ref()
            .map_or((min - pad, max + pad), |d| (d.lo, d.hi));
        let (res, paint) = ui.allocate_painter(
            Vec2::new(ui.available_width().max(240.), 208.),
            Sense::click_and_drag(),
        );
        let r = res.rect;
        let rect = Rect::from_min_max(r.min + Vec2::new(64., 10.), r.max - Vec2::new(19., 23.));
        paint.rect_filled(r, 6., Color32::from_rgb(14, 20, 30));
        let duration = p.duration();
        let xy = |t: f32, v: f32| {
            pos2(
                rect.left() + t / duration * rect.width(),
                rect.bottom() - (v - lo) / (hi - lo) * rect.height(),
            )
        };
        let coords = |pt: Pos2| {
            let q = rect.clamp(pt);
            (
                (q.x - rect.left()) / rect.width() * duration,
                lo + (rect.bottom() - q.y) / rect.height() * (hi - lo),
            )
        };
        let grid = Stroke::new(1_f32, Color32::from_rgb(43, 55, 74));
        for i in 0..=4 {
            let t = i as f32 / 4.;
            let y = lo + (hi - lo) * t;
            paint.line_segment([xy(0., y), xy(duration, y)], grid);
            paint.text(
                xy(0., y) - Vec2::X * 6.,
                Align2::RIGHT_CENTER,
                format!("{y:.3}"),
                FontId::monospace(10.),
                MUTED,
            );
            paint.line_segment([xy(duration * t, lo), xy(duration * t, hi)], grid);
            paint.text(
                xy(duration * t, lo) + Vec2::Y * 5.,
                Align2::CENTER_TOP,
                format!("{:.2}", duration * t),
                FontId::monospace(10.),
                MUTED,
            );
        }
        if lo < 0. && hi > 0. {
            paint.line_segment([xy(0., 0.), xy(duration, 0.)], Stroke::new(1_f32, MUTED));
        }
        paint.line_segment([xy(p.time, lo), xy(p.time, hi)], Stroke::new(1.5_f32, GOLD));
        let ink = if metric {
            ACCENT
        } else if editable.is_some() {
            COLORS[self.axis]
        } else {
            MUTED
        };
        let mut grabs = vec![];
        let mut points = Vec::new();
        if metric {
            points.extend(dots.iter().map(|&(t, v)| xy(t, v)));
        } else {
            let curve = self.drag.as_ref().map_or(curve, |d| &d.curve);
            if !curve.bounded {
                points.push(xy(0., curve.keys[0].value));
            }
            for (i, &k) in curve.keys.iter().enumerate() {
                let pt = xy(k.time_seconds, k.value);
                points.push(pt);
                grabs.push((pt, Grip::Key(i)));
                if let Some(&b) = curve.keys.get(i + 1) {
                    let dt = b.time_seconds - k.time_seconds;
                    if k.mode == Mode::Hold {
                        points.push(xy(b.time_seconds, k.value));
                    } else {
                        let h = k.handles(b);
                        for j in 1..=40 {
                            let u = j as f32 / 40.;
                            let xx = crate::graph::cubic(0., h[0][0], h[1][0], 1., u);
                            points.push(xy(
                                k.time_seconds + dt * xx,
                                crate::graph::cubic(k.value, h[0][1], h[1][1], b.value, u),
                            ));
                        }
                        if self.key == i && editable.is_some() {
                            for (j, [x, y]) in h.into_iter().enumerate() {
                                let handle = xy(k.time_seconds + dt * x, y);
                                let anchor = if j == 0 {
                                    pt
                                } else {
                                    xy(b.time_seconds, b.value)
                                };
                                paint.line_segment([anchor, handle], Stroke::new(1.25_f32, GOLD));
                                grabs.push((handle, Grip::Handle(i, j)));
                            }
                        }
                    }
                }
            }
            if !curve.bounded {
                points.push(xy(duration, curve.keys.last().unwrap().value));
            }
        }
        if metric && self.worker.is_some() {
            paint.text(
                rect.center(),
                Align2::CENTER_CENTER,
                "Расчёт движения…",
                FontId::proportional(14.),
                MUTED,
            );
        }
        if points.len() > 1 {
            paint.add(egui::Shape::line(points, Stroke::new(2_f32, ink)));
        }
        for (pt, g) in &grabs {
            match *g {
                Grip::Key(i) => {
                    paint.circle(
                        *pt,
                        if i == self.key { 5.5 } else { 4. },
                        if i == self.key { Color32::WHITE } else { ink },
                        Stroke::new(1.5_f32, VIEWPORT),
                    );
                }
                Grip::Handle(..) => {
                    paint.circle(*pt, 4.5, VIEWPORT, Stroke::new(2_f32, GOLD));
                }
            }
        }
        let nearest = |pt: Pos2| {
            grabs
                .iter()
                .filter(|(q, _)| q.distance(pt) < 11.)
                .min_by(|(a, _), (b, _)| a.distance_sq(pt).total_cmp(&b.distance_sq(pt)))
                .map(|v| v.1)
        };
        if let Some(pt) = res.hover_pos() {
            let (t, v) = coords(pt);
            res.clone().on_hover_text(format!("{t:.4} с   ·   {v:.4}"));
        }
        if res.clicked()
            && let Some(pt) = res.interact_pointer_pos()
        {
            if let Some(Grip::Key(i)) = nearest(pt) {
                self.key = i;
                *action = Some(Task::Seek(curve.keys[i].time_seconds));
            } else {
                *action = Some(Task::Seek(coords(pt).0));
            }
        }
        if !metric && let Some(id) = editable {
            if res.drag_started()
                && let Some(g) = ui.input(|i| i.pointer.press_origin()).and_then(nearest)
            {
                if let Grip::Key(i) = g {
                    self.key = i;
                }
                self.drag = Some(Drag {
                    grip: g,
                    curve: curve.clone(),
                    lo,
                    hi,
                });
            }
            if let Some(d) = &mut self.drag
                && let Some(pt) = res.interact_pointer_pos()
            {
                let (time, value) = coords(pt);
                let keys = &mut d.curve.keys;
                match d.grip {
                    Grip::Key(i) => {
                        let start = if i == 0 {
                            0.
                        } else {
                            keys[i - 1].time_seconds + 0.00002
                        };
                        let end = keys
                            .get(i + 1)
                            .map_or(duration, |v| v.time_seconds - 0.00002);
                        if start <= end {
                            keys[i].time_seconds = time.clamp(start, end);
                        }
                        keys[i].value = value;
                    }
                    Grip::Handle(i, j) => {
                        let k = keys[i];
                        let b = keys[i + 1];
                        let mut handles = k.handles(b);
                        let x = (time - k.time_seconds) / (b.time_seconds - k.time_seconds);
                        handles[j] = [
                            if j == 0 {
                                x.clamp(0., handles[1][0])
                            } else {
                                x.clamp(handles[0][0], 1.)
                            },
                            value,
                        ];
                        keys[i].mode = Mode::Bezier;
                        keys[i].handles = Some(handles);
                    }
                }
            }
            if res.drag_stopped()
                && let Some(d) = self.drag.take()
            {
                *action = Some(Task::Curve(id, d.curve));
            }
        }
    }
    fn keys(
        &mut self,
        ui: &mut egui::Ui,
        p: &Project,
        l: &Layer,
        source: &Curve,
        action: &mut Option<Task>,
    ) {
        let id = l.layer_id;
        let existing = l.curve(self.node, self.channel, self.axis);
        let mut c = existing.cloned().unwrap_or_else(|| Curve {
            keys: vec![],
            ..source.clone()
        });
        let mut dirty = false;
        ui.horizontal_wrapped(|ui| {
            if ui
                .button("+ Ключ")
                .on_hover_text("Добавить ключ под курсором")
                .clicked()
            {
                let t = p.time;
                let idx = c.keys.partition_point(|v| v.time_seconds < t);
                if let Some(i) = c
                    .keys
                    .iter()
                    .position(|v| (v.time_seconds - t).abs() < 0.00001)
                {
                    self.key = i;
                } else {
                    let v = c.sample(t).unwrap_or_else(|| {
                        if l.blend == Blend::Additive {
                            0.
                        } else {
                            source.sample(t).unwrap_or_default()
                        }
                    });
                    c.keys.insert(
                        idx,
                        Key {
                            time_seconds: t,
                            value: v,
                            mode: Mode::Smooth,
                            handles: None,
                        },
                    );
                    self.key = idx;
                    dirty = true;
                }
            }
            if existing.is_none() {
                if l.blend == Blend::Override && ui.button("Взять ключи базы").clicked()
                {
                    c = source.clone();
                    dirty = true;
                }
                ui.weak("Серым показаны исходные ключи");
            } else {
                if ui.button("Убрать ключ").clicked() {
                    c.keys.remove(self.key.min(c.keys.len() - 1));
                    self.key = self.key.saturating_sub(1);
                    dirty = true;
                }
                dirty |= ui
                    .checkbox(&mut c.bounded, "Только между ключами")
                    .changed();
            }
        });
        if !c.keys.is_empty() {
            let i = self.key.min(c.keys.len() - 1);
            let b = c.keys.get(i + 1).copied();
            let key = &mut c.keys[i];
            ui.horizontal_wrapped(|ui| {
                ui.label(format!("Ключ {}", i + 1));
                dirty |= ui
                    .add(
                        egui::DragValue::new(&mut key.time_seconds)
                            .range(0.0..=p.duration())
                            .speed(0.002)
                            .suffix(" с"),
                    )
                    .changed();
                dirty |= ui
                    .add(
                        egui::DragValue::new(&mut key.value)
                            .speed(if self.channel == Channel::Rotation {
                                0.1
                            } else {
                                0.002
                            })
                            .suffix(if self.channel == Channel::Rotation {
                                "°"
                            } else {
                                " м"
                            }),
                    )
                    .changed();
                if let Some(b) = b {
                    let old = key.mode;
                    egui::ComboBox::from_id_salt("shape")
                        .selected_text(modes(old))
                        .show_ui(ui, |ui| {
                            for mode in [
                                Mode::Linear,
                                Mode::Hold,
                                Mode::Smooth,
                                Mode::EaseIn,
                                Mode::EaseOut,
                                Mode::Bezier,
                            ] {
                                ui.selectable_value(&mut key.mode, mode, modes(mode));
                            }
                        });
                    if old != key.mode {
                        key.handles = (key.mode == Mode::Bezier).then(|| key.handles(b));
                        dirty = true;
                    }
                }
            });
            if let Some(h) = &mut key.handles
                && b.is_some()
            {
                ui.horizontal_wrapped(|ui| {
                    for (n, pt) in h.iter_mut().enumerate() {
                        ui.label(format!("P{}", n + 1));
                        dirty |= ui
                            .add(
                                egui::DragValue::new(&mut pt[0])
                                    .range(0.0..=1.)
                                    .speed(0.005)
                                    .prefix("t "),
                            )
                            .changed();
                        dirty |= ui
                            .add(egui::DragValue::new(&mut pt[1]).speed(0.005).prefix("y "))
                            .changed();
                    }
                });
            }
        }
        if dirty {
            *action = Some(Task::Curve(id, c));
        }
    }
    fn body(
        &mut self,
        ui: &mut egui::Ui,
        p: &Project,
        rig: &Rig,
        selected: Option<usize>,
        action: &mut Option<Task>,
    ) {
        let ls = p.stack().map(|s| s.layers.as_slice()).unwrap_or_default();
        self.layers(ui, ls, action);
        let layer = ls.iter().find(|l| Some(l.layer_id) == self.layer);
        ui.separator();
        self.select_channel(ui, p, rig, selected, layer);
        ui.horizontal_wrapped(|ui| {
            for (i, label) in [
                "Кривая",
                "Скорость · м/с",
                "Ускорение · м/с²",
                "Поворот · °/с",
            ]
            .iter()
            .enumerate()
            {
                if ui.selectable_value(&mut self.tab, i, *label).changed() {
                    self.drag = None;
                }
            }
            ui.checkbox(&mut self.trail, "Дуга в 3D");
        });
        if self
            .cache
            .as_ref()
            .is_some_and(|(r, n, _)| *r != p.revision || *n != self.node)
        {
            self.cache = None;
        }
        if let Some(job) = &self.worker {
            match job.rx.try_recv() {
                Ok(result) => {
                    if job.revision == p.revision && job.node == self.node {
                        let rows = result.unwrap_or_else(|e| {
                            self.error = true;
                            self.notice = e.to_string();
                            vec![]
                        });
                        self.cache = Some((job.revision, job.node, rows));
                    }
                    self.worker = None;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.worker = None;
                    self.error = true;
                    self.notice = "Ошибка расчёта движения".into();
                }
                _ => {}
            }
        }
        if (self.trail || self.tab > 0) && self.cache.is_none() && self.worker.is_none() {
            let (tx, rx) = std::sync::mpsc::channel();
            let node = self.node;
            let ctx = ui.ctx().clone();
            let snapshot = p.scratch();
            let fps = (120. / p.duration()).clamp(1., 60.) as u32;
            self.worker = Some(PendingSamples {
                revision: p.revision,
                node,
                rx,
            });
            std::thread::spawn(move || {
                let _ = tx.send(snapshot.graph_samples(node, 0., snapshot.duration(), fps));
                ctx.request_repaint();
            });
        }
        if let Ok(source) = p.base_curve(self.node, self.channel, self.axis) {
            let current = layer.and_then(|l| l.curve(self.node, self.channel, self.axis));
            self.key = self.key.min(current.unwrap_or(&source).keys.len() - 1);
            let editable = layer
                .filter(|l| !l.locked && current.is_some())
                .map(|l| l.layer_id);
            self.draw_plot(ui, p, current.unwrap_or(&source), editable, action);
            if self.tab == 0 {
                if let Some(l) = layer {
                    ui.add_enabled_ui(!l.locked, |ui| {
                        self.keys(ui, p, l, &source, action);
                    });
                    ui.weak("Потяните точку или золотую ручку. Интерполяция идёт от выбранного ключа вправо.");
                } else {
                    ui.weak("Создайте слой для редактирования. Исходные ключи сохранятся.");
                }
            } else {
                ui.weak("Показано фактическое движение в мире после IK и контактов. Нажмите на график для перехода.");
            }
        }
        if let Some(l) = layer
            && p.content
                .chains
                .iter()
                .any(|c| c.tip_id == self.node && c.enabled)
        {
            ui.separator();
            ui.add_enabled_ui(!l.locked, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.strong("Дуга IK");
                    for (i, tag) in ["От ", "До "].iter().enumerate() {
                        ui.add(
                            egui::DragValue::new(&mut self.range[i])
                                .range(0.0..=p.duration())
                                .speed(0.01)
                                .prefix(*tag)
                                .suffix(" с"),
                        );
                    }
                    if ui.small_button("Весь клип").clicked() {
                        self.range = [0., p.duration()];
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    ui.label("Изгиб, м");
                    for (i, tag) in ["X ", "Y ", "Z "].iter().enumerate() {
                        ui.add(
                            egui::DragValue::new(&mut self.bend[i])
                                .speed(0.002)
                                .prefix(*tag),
                        );
                    }
                    for (i, h) in self.handles.iter_mut().enumerate() {
                        ui.add(
                            egui::DragValue::new(h)
                                .speed(0.005)
                                .range(0.0..=1.)
                                .prefix(format!("t{} ", i + 1)),
                        );
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    let exists = l
                        .curves
                        .iter()
                        .any(|c| c.node_id == self.node && c.channel == Channel::IkTarget);
                    if exists {
                        ui.checkbox(&mut self.replace, "Заменить XYZ цели");
                    }
                    if ui
                        .add_enabled(!exists || self.replace, primary("Создать дугу"))
                        .clicked()
                    {
                        *action = Some(Task::Arc(ArcEdit {
                            node_id: self.node,
                            layer_id: l.layer_id,
                            from_seconds: self.range[0],
                            to_seconds: self.range[1],
                            bend_m: self.bend,
                            handles_x: Some(self.handles),
                            replace: self.replace,
                        }));
                        self.channel = Channel::IkTarget;
                        self.axis = 1;
                        self.key = 0;
                        self.tab = 0;
                        self.replace = false;
                    }
                });
            });
        }
        if ui
            .button("Запечь в копию FK…")
            .on_hover_text("Активный клип после всех слоёв и IK → новый .animproj")
            .clicked()
            && let Some(path) = rfd::FileDialog::new()
                .add_filter("Проект", &["animproj"])
                .set_file_name("Baked.animproj")
                .save_file()
        {
            *action = Some(Task::Bake(path));
        }
        if !self.notice.is_empty() {
            ui.colored_label(
                if self.error {
                    Color32::LIGHT_RED
                } else {
                    ACCENT
                },
                &self.notice,
            );
        }
    }
}

impl Viewer {
    pub(super) fn graph_panel(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.graph_bake {
            match rx.try_recv() {
                Ok(result) => {
                    self.graph_bake = None;
                    self.graph.error = result.is_err();
                    self.graph.notice = result.unwrap_or_else(|e| e.to_string());
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.graph_bake = None;
                    self.error = Some("Запекание прервано".into());
                }
                _ => {}
            }
        }
        if !self.graph.visible || self.blocked() {
            return;
        }
        let shared = self.project.clone();
        let p = shared.read().unwrap();
        let mut open = true;
        let mut action = None;
        let stamp = (p.source, p.clip_id, p.revision);
        let blocked = self.figure.active() || p.has_window_preview() || p.has_pose_overrides();
        egui::Window::new("Graph Editor  ·  Кривые и слои")
            .open(&mut open)
            .default_width(645.)
            .default_height(660.)
            .max_width(ctx.screen_rect().width() * 0.95)
            .max_height(ctx.screen_rect().height() * 0.88)
            .vscroll(true)
            .show(ctx, |ui| {
                let (Some(clip), Some(rig)) = (p.clip_id, p.rig.as_deref()) else {
                    ui.label("Выберите клип");
                    return;
                };
                if p.duration() <= 0. || rig.nodes.is_empty() {
                    ui.label("Нужен клип ненулевой длины");
                    return;
                }
                self.graph.init(&p, clip, self.selected);
                if blocked {
                    ui.colored_label(GOLD, "Завершите запись или примените правки позы.");
                }
                if self.graph_bake.is_some() {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Запекание поз в отдельный проект…");
                    });
                }
                ui.add_enabled_ui(!blocked && self.graph_bake.is_none(), |ui| {
                    self.graph.body(ui, &p, rig, self.selected, &mut action)
                });
            });
        self.graph.visible = open;
        if !open || blocked {
            self.graph.drag = None;
            return;
        }
        let Some(task) = action else { return };
        drop(p);
        let panel = &mut self.graph;
        let mut p = shared.write().unwrap();
        let rev = p.revision;
        if stamp != (p.source, p.clip_id, rev) {
            panel.error = true;
            panel.notice = "Клип изменён. Повторите операцию.".into();
            return;
        }
        let mut msg = "Готово".to_owned();
        let result = (|| -> anyhow::Result<()> {
            match task {
                Task::Edit(e) => {
                    let new = e.layer_id.is_none() || e.duplicate;
                    let id = p.edit_layer(rev, e)?;
                    if new
                        && let Some(l) = p
                            .stack()
                            .and_then(|s| s.layers.iter().find(|l| l.layer_id == id))
                    {
                        panel.select(l);
                    }
                }
                Task::Curve(id, c) => p.set_curves(rev, id, vec![c])?,
                Task::Arc(e) => p.set_arc(rev, e)?,
                Task::Seek(t) => {
                    p.set_view(stamp.1, t)?;
                    self.figure.stop_frames();
                    msg.clear();
                }
                Task::Bake(path) => {
                    let (tx, rx) = std::sync::mpsc::channel();
                    let ctx = ctx.clone();
                    let fps = self.figure.fps;
                    let snap = p.scratch();
                    self.graph_bake = Some(rx);
                    msg.clear();
                    std::thread::spawn(move || {
                        let result = snap
                            .bake_graph(&path, fps)
                            .map(|n| format!("Сохранено {n} поз  ·  {}", path.display()));
                        let _ = tx.send(result);
                        ctx.request_repaint();
                    });
                }
            }
            Ok(())
        })();
        panel.error = result.is_err();
        panel.notice = result.map_or_else(|e| e.to_string(), |_| msg);
        ctx.request_repaint();
    }
    pub(super) fn draw_graph_trail(&self, painter: &egui::Painter, pr: &Projection, p: &Project) {
        let panel = &self.graph;
        if !panel.visible || !panel.trail || panel.source != p.clip_id.map(|id| (p.source, id)) {
            return;
        }
        if let Some((rev, _, rows)) = &panel.cache
            && *rev == p.revision
        {
            for (i, pair) in rows.windows(2).enumerate() {
                let v = pr.point(pair[0].position_m);
                let w = pr.point(pair[1].position_m);
                painter.line_segment([v, w], Stroke::new(2_f32, GOLD));
                if i % 5 == 0 {
                    painter.circle_filled(v, 3., ACCENT);
                }
            }
        }
    }
}
