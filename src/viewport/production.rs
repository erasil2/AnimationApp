use super::*;
use crate::production::{
    montage::{self, Part, Plan, RootMode},
    transfer::{Mapping, Transfer},
};
use std::sync::mpsc::{Receiver, TryRecvError};
enum Output {
    Map(Mapping),
    Preview(Box<Project>, Option<Mapping>),
    Saved(PathBuf),
}
#[derive(Default)]
pub(super) struct Panel {
    pub visible: bool,
    stamp: Option<(u64, usize)>,
    revision: u64,
    tab: usize,
    plan: Option<Plan>,
    selected: usize,
    transfer: Transfer,
    mapping: Option<Mapping>,
    pair: [usize; 2],
    preview: Option<Box<Project>>,
    task: Option<Receiver<anyhow::Result<Output>>>,
    message: String,
    error: bool,
    pose: String,
    renamed: String,
    mirror: bool,
    weight: f32,
    confirm: bool,
    cam: Camera,
    buffer: f32,
    last_path: Option<PathBuf>,
}
enum Job {
    Preview,
    Map,
    Save(PathBuf),
    Open(PathBuf),
    Pose(&'static str),
    Seek(f32),
}
fn val(ui: &mut egui::Ui, label: &str, x: &mut f32, lo: f32, hi: f32) {
    ui.label(label);
    ui.add(
        egui::DragValue::new(x)
            .range(lo..=hi)
            .speed(0.005)
            .max_decimals(5),
    );
}
fn window(ui: &mut egui::Ui, label: &str, w: &mut Option<[f32; 2]>, lo: f32, hi: f32) {
    ui.horizontal_wrapped(|ui| {
        let mut on = w.is_some();
        if ui.checkbox(&mut on, label).changed() {
            *w = on.then_some([lo + (hi - lo) * 0.65, lo + (hi - lo) * 0.85]);
        }
        if let Some([a, b]) = w {
            val(ui, "от", a, 0., hi.max(lo));
            val(ui, "до", b, 0., hi.max(lo));
            if *a < lo || *a >= *b || *b > hi {
                ui.colored_label(GOLD, "За границами фрагмента");
            }
        }
    });
}
fn pick(ui: &mut egui::Ui, label: &str, values: &[(usize, String)], v: &mut usize) {
    egui::ComboBox::from_label(label)
        .selected_text(
            values
                .iter()
                .find(|(i, _)| i == v)
                .map_or("—", |(_, n)| n.as_str()),
        )
        .show_ui(ui, |ui| {
            for (i, n) in values {
                ui.selectable_value(v, *i, format!("{i} · {n}"));
            }
        });
}
impl Panel {
    pub(super) fn busy(&self) -> bool {
        self.task.is_some()
    }
    fn montage(&mut self, ui: &mut egui::Ui, p: &Project, rig: &Rig, job: &mut Option<Job>) {
        let plan = self.plan.as_mut().unwrap();
        let clips = p
            .content
            .clips
            .iter()
            .enumerate()
            .map(|(i, c)| (i, c.name.clone()))
            .collect::<Vec<_>>();
        ui.horizontal_wrapped(|ui| {
            ui.label("Название");
            ui.add(egui::TextEdit::singleline(&mut plan.name).desired_width(145.));
            ui.label("FPS");
            ui.add(egui::DragValue::new(&mut plan.fps).range(1..=240));
            val(ui, "Петля · с", &mut plan.loop_seconds, 0., 600.);
        });
        ui.horizontal_wrapped(|ui| {
            let roots = rig
                .order
                .iter()
                .copied()
                .filter(|i| rig.nodes[*i].joint)
                .map(|i| (i, rig.nodes[i].name.clone()))
                .collect::<Vec<_>>();
            pick(ui, "Корень", &roots, &mut plan.root_id);
            ui.selectable_value(&mut plan.root_mode, RootMode::Keep, "Оставить");
            ui.selectable_value(&mut plan.root_mode, RootMode::InPlace, "На месте")
                .on_hover_text("Убрать XZ, сохранить поворот");
            ui.selectable_value(&mut plan.root_mode, RootMode::Extract, "Извлечь XZ + Y")
                .on_hover_text("Отделить горизонтальный путь и поворот вокруг вертикали");
        });
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            for (i, s) in plan.parts.iter().enumerate() {
                if ui
                    .selectable_label(i == self.selected, format!("{} · {}", i + 1, s.label))
                    .clicked()
                {
                    self.selected = i;
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            let i = self.selected;
            if ui
                .add_enabled(plan.parts.len() < 32, egui::Button::new("+ Фрагмент"))
                .clicked()
            {
                let mut next = plan.parts[i].clone();
                let available =
                    (next.to_seconds - next.from_seconds) / next.speed - next.blend_seconds;
                next.blend_seconds = 0.15_f32.min(available.max(0.) * 0.4);
                next.combo = None;
                next.cancel = None;
                plan.parts.insert(i + 1, next);
                self.selected = i + 1;
            }
            if ui
                .add_enabled(i > 0, egui::Button::new("← Раньше"))
                .clicked()
            {
                plan.parts.swap(i, i - 1);
                self.selected = i - 1;
            }
            if ui
                .add_enabled(i + 1 < plan.parts.len(), egui::Button::new("Позже →"))
                .clicked()
            {
                plan.parts.swap(i, i + 1);
                self.selected = i + 1;
            }
            if ui
                .add_enabled(plan.parts.len() > 1, egui::Button::new("Убрать"))
                .clicked()
            {
                plan.parts.remove(i);
                self.selected = i.min(plan.parts.len() - 1);
            }
            plan.parts[0].blend_seconds = 0.;
        });
        let s = &mut plan.parts[self.selected];
        ui.horizontal_wrapped(|ui| {
            let old = s.clip_id;
            pick(ui, "Клип", &clips, &mut s.clip_id);
            if old != s.clip_id {
                let fade = s.blend_seconds;
                *s = Part::full(p, s.clip_id).unwrap();
                s.blend_seconds = fade;
            }
            ui.label("Метка");
            ui.add(egui::TextEdit::singleline(&mut s.label).desired_width(150.));
        });
        let d = p.content.clips[s.clip_id].duration;
        ui.horizontal_wrapped(|ui| {
            val(ui, "От · с", &mut s.from_seconds, 0., d);
            val(ui, "До", &mut s.to_seconds, 0., d);
            val(ui, "Скорость ×", &mut s.speed, 0.05, 8.);
            if self.selected > 0 {
                val(ui, "Сведение · с", &mut s.blend_seconds, 0., 600.);
            }
        });
        ui.horizontal_wrapped(|ui| {
            val(ui, "Шаг X · м", &mut s.travel_m.x, -1000., 1000.);
            val(ui, "Z · м", &mut s.travel_m.z, -1000., 1000.);
        });
        window(ui, "Окно комбо", &mut s.combo, s.from_seconds, s.to_seconds);
        window(
            ui,
            "Прерывание",
            &mut s.cancel,
            s.from_seconds,
            s.to_seconds,
        );
        ui.weak(
            "Окна задаются по времени исходного клипа. Сведение и петля — в секундах результата.",
        );
        if let Some(seq) = p.clip_id.and_then(|i| p.content.sequences.get(&i)) {
            ui.separator();
            ui.strong("Открытый монтаж · клик по метке для перехода");
            val(ui, "Буфер · мс", &mut self.buffer, 0., 500.);
            for (i, sec) in seq.sections.iter().enumerate() {
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .button(format!("{} · {:.3}", sec.label, sec.start))
                        .clicked()
                    {
                        *job = Some(Job::Seek(sec.start));
                    }
                    for (gate, label, kind) in [
                        (sec.combo, "Комбо", "combo"),
                        (sec.cancel, "Отмена", "cancel"),
                    ] {
                        if let Some([a, b]) = gate {
                            let ok = seq
                                .evaluate(i, kind, p.time, self.buffer)
                                .is_ok_and(|v| v.accepted);
                            if ui
                                .selectable_label(ok, format!("{label} {a:.3}–{b:.3}"))
                                .clicked()
                            {
                                *job = Some(Job::Seek(a));
                            }
                        }
                    }
                });
            }
        }
    }
    fn mapping(&mut self, ui: &mut egui::Ui, job: &mut Option<Job>) {
        let v = &mut self.transfer;
        let old = (v.target.clone(), v.mirror);
        ui.horizontal_wrapped(|ui| {
            for (value, label) in [("current", "Этот риг"), ("R6", "R6"), ("R15", "R15")] {
                ui.selectable_value(&mut v.target, value.to_owned(), label);
            }
            if ui.button("Выбрать риг…").clicked()
                && let Some(path) = rfd::FileDialog::new()
                    .add_filter("Риг", &["glb", "animproj"])
                    .pick_file()
            {
                v.target = path.display().to_string();
            }
            ui.checkbox(&mut v.mirror, "Зеркально");
            ui.checkbox(&mut v.copy_props, "Предметы");
        });
        if old.0 != v.target || old.1 != v.mirror {
            self.mapping = None;
            v.mapping.clear();
        }
        if !matches!(v.target.as_str(), "current" | "R6" | "R15") {
            ui.weak(&v.target);
        }
        ui.horizontal_wrapped(|ui| {
            val(ui, "Скорость ×", &mut v.speed, 0.05, 8.);
            val(ui, "Амплитуда ×", &mut v.amplitude, 0., 2.);
            val(ui, "Путь ×", &mut v.travel_scale, 0., 10.);
            ui.label("FPS");
            ui.add(egui::DragValue::new(&mut v.fps).range(1..=240));
        });
        if ui.button("Сопоставить кости").clicked() {
            *job = Some(Job::Map);
        }
        if let Some(m) = &self.mapping {
            ui.label(format!(
                "Пар {}  ·  без пары в источнике {}  ·  в цели {}",
                m.pairs.len(),
                m.missing_source.len(),
                m.unmapped_target.len()
            ));
            ui.horizontal_wrapped(|ui| {
                pick(ui, "Из", &m.source_names, &mut self.pair[0]);
                pick(ui, "В", &m.target_names, &mut self.pair[1]);
                if ui.button("Назначить").clicked() {
                    v.mapping
                        .retain(|[i, j]| *i != self.pair[0] && *j != self.pair[1]);
                    v.mapping.push(self.pair);
                    *job = Some(Job::Map);
                }
                if ui.button("Авто").clicked() {
                    v.mapping.clear();
                    *job = Some(Job::Map);
                }
            });
            ui.collapsing("Таблица костей", |ui| {
                for (i, name) in &m.source_names {
                    let pair = m.pairs.iter().find(|pair| pair[0] == *i);
                    let text = pair
                        .and_then(|p| m.target_names.iter().find(|(j, _)| *j == p[1]))
                        .map_or("—", |(_, n)| n.as_str());
                    ui.label(format!("{name}   →   {text}"));
                }
            });
        }
    }

    fn poses(&mut self, ui: &mut egui::Ui, p: &Project, job: &mut Option<Job>) {
        ui.label(format!(
            "Текущий момент {:.4} с · поз в проекте {}",
            p.time,
            p.content.library.len()
        ));
        ui.horizontal_wrapped(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.pose)
                    .hint_text("Имя позы")
                    .desired_width(186.),
            );
            if ui.button("Запомнить позу").clicked() {
                *job = Some(Job::Pose("capture"));
            }
            ui.checkbox(&mut self.mirror, "Зеркально");
        });
        ui.weak(
            "Сохраняются исходные ключи и контроллеры. Слои и опоры рассчитываются при вставке.",
        );
        ui.horizontal_wrapped(|ui| {
            for n in p.content.library.keys() {
                if ui.selectable_label(self.pose == *n, n).clicked() {
                    self.pose = n.clone();
                    self.confirm = false;
                }
            }
        });
        if p.content.library.contains_key(&self.pose) {
            ui.horizontal_wrapped(|ui| {
                ui.add(egui::Slider::new(&mut self.weight, 0.01..=1.).text("Вес"));
                if ui.add(primary("Вставить ключ")).clicked() {
                    *job = Some(Job::Pose("apply"));
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.renamed)
                        .desired_width(150.)
                        .hint_text("Новое имя"),
                );
                if ui.button("Переименовать").clicked() {
                    *job = Some(Job::Pose("rename"));
                }
                if ui
                    .button(if self.confirm {
                        "Подтвердить удаление"
                    } else {
                        "Удалить позу"
                    })
                    .clicked()
                {
                    if self.confirm {
                        *job = Some(Job::Pose("remove"));
                    } else {
                        self.confirm = true;
                    }
                }
            });
        }
    }
    fn result(&mut self, ui: &mut egui::Ui, job: &mut Option<Job>) {
        let Some(p) = self.preview.as_mut() else {
            return;
        };
        let d = p.duration();
        ui.horizontal_wrapped(|ui| {
            if ui
                .button(if p.playing {
                    "Пауза"
                } else {
                    "Смотреть"
                })
                .clicked()
            {
                p.playing = !p.playing;
            }
            if ui
                .add(egui::Slider::new(&mut p.time, 0.0..=d).suffix(" с"))
                .changed()
            {
                p.playing = false;
            }
            if ui.add(primary("Сохранить копию…")).clicked()
                && let Some(path) = rfd::FileDialog::new()
                    .add_filter("Проект", &["animproj"])
                    .set_file_name("Motion.animproj")
                    .save_file()
            {
                *job = Some(Job::Save(path));
            }
        });
        if p.playing {
            p.time = (p.time + ui.input(|i| i.stable_dt).min(0.1)) % d;
            ui.ctx().request_repaint();
        }
        if let Ok(pose) = p.pose(p.clip_id, p.time)
            && let Ok(rig) = p.rig()
        {
            let (res, paint) =
                ui.allocate_painter(Vec2::new(ui.available_width(), 222.), Sense::drag());
            if res.dragged() {
                self.cam.yaw += res.drag_delta().x * 0.01;
                self.cam.pitch = (self.cam.pitch + res.drag_delta().y * 0.01).clamp(-1.45, 1.45);
            }
            paint.rect_filled(res.rect, 4., VIEWPORT);
            let pr = self.cam.projection(res.rect);
            draw_grid(&paint, &pr, self.cam.center, self.cam.radius);
            draw_surfaces(&paint, &pr, rig, &pose, &p.content.props, true);
            if rig.surfaces.is_empty() {
                for (i, n) in rig.nodes.iter().enumerate() {
                    if n.joint
                        && let Some(j) = n.parent
                    {
                        paint.line_segment(
                            [
                                pr.point(pose.world[i].w_axis.truncate()),
                                pr.point(pose.world[j].w_axis.truncate()),
                            ],
                            Stroke::new(2_f32, ACCENT),
                        );
                    }
                }
            }
        }
        if let Some(seq) = p.content.sequences.get(&0) {
            let (combo, cancel) = seq.gates(p.time);
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(if combo.is_empty() { MUTED } else { ACCENT }, "Комбо");
                ui.colored_label(if cancel.is_empty() { MUTED } else { GOLD }, "Прерывание");
                if let Some(end) = seq.trajectory.last() {
                    ui.label(format!(
                        "Путь X {:.3} · Z {:.3} м · {:.2}°",
                        end.translation_m.x, end.translation_m.z, end.yaw_deg
                    ));
                }
            });
        }
        if let Some(a) = p.content.attacks.get(&0) {
            ui.horizontal_wrapped(|ui| {
                for e in &a.events {
                    if ui
                        .small_button(format!("{} {:.3}", e.name, e.time_seconds))
                        .clicked()
                    {
                        p.time = e.time_seconds;
                        p.playing = false;
                    }
                }
            });
        }
        ui.separator();
    }
    fn poll(&mut self) {
        let Some(rx) = &self.task else {
            return;
        };
        let response = match rx.try_recv() {
            Ok(v) => v,
            Err(TryRecvError::Empty) => return,
            Err(_) => Err(anyhow::anyhow!("Фоновая операция прервана")),
        };
        self.task = None;
        self.error = response.is_err();
        self.message = match response {
            Err(e) => e.to_string(),
            Ok(Output::Map(m)) => {
                self.pair = m.pairs.first().copied().unwrap_or_else(|| {
                    [
                        m.source_names.first().map_or(0, |p| p.0),
                        m.target_names.first().map_or(0, |p| p.0),
                    ]
                });
                self.mapping = Some(m);
                "Карта готова".into()
            }
            Ok(Output::Preview(out, map)) => {
                if let Some(m) = map {
                    self.mapping = Some(m);
                }
                if let Ok(pose) = out.pose(out.clip_id, 0.)
                    && let Ok(rig) = out.rig()
                {
                    self.cam.fit(rig, &pose, &out.content.props);
                }
                let (dist, angle) = montage::seam(&out).unwrap_or_default();
                let s = format!(
                    "{:.3} с  ·  расхождение краёв {:.4} м / {:.2}°",
                    out.duration(),
                    dist,
                    angle
                );
                self.preview = Some(out);
                s
            }
            Ok(Output::Saved(path)) => {
                let s = format!("Сохранено · {}", path.display());
                self.last_path = Some(path);
                s
            }
        };
    }
}
impl Viewer {
    pub(super) fn production_window(&mut self, ctx: &egui::Context) {
        self.production.poll();
        if !self.production.visible || self.blocked() {
            return;
        }
        let shared = self.project.clone();
        let p = shared.read().unwrap();
        let stamp = (p.source, p.clip_id, p.revision);
        let panel = &mut self.production;
        let mut open = true;
        let mut job = None;
        egui::Window::new("Монтаж и перенос")
            .open(&mut open)
            .default_width(555.)
            .default_height(690.)
            .max_width(ctx.screen_rect().width() * 0.94)
            .max_height(ctx.screen_rect().height() * 0.89)
            .vscroll(true)
            .show(ctx, |ui| {
                let (Some(clip), Ok(rig)) = (p.clip_id, p.rig()) else {
                    ui.label("Выберите клип");
                    return;
                };
                if panel.busy() {
                    ui.spinner();
                    ui.label("Расчёт на копии проекта…");
                    return;
                }
                if panel.stamp != Some((p.source, clip)) {
                    let Ok(plan) = Plan::initial(&p) else {
                        ui.label("Выберите риг");
                        return;
                    };
                    *panel = Panel {
                        visible: true,
                        stamp: Some((p.source, clip)),
                        plan: Some(plan),
                        weight: 1.,
                        pose: "Pose 1".into(),
                        buffer: 100.,
                        ..Default::default()
                    };
                }
                if panel.revision != p.revision {
                    panel.preview = None;
                    panel.revision = p.revision;
                }
                ui.horizontal_wrapped(|ui| {
                    for (i, label) in ["Клипы и комбо", "Перенос и варианты", "Библиотека поз"]
                        .iter()
                        .enumerate()
                    {
                        if ui.selectable_value(&mut panel.tab, i, *label).changed() {
                            panel.preview = None;
                            panel.message.clear();
                        }
                    }
                });
                if self.figure.active() || p.has_window_preview() || p.has_pose_overrides() {
                    ui.colored_label(GOLD, "Завершите запись или правку позы");
                    return;
                }
                if !panel.message.is_empty() {
                    ui.colored_label(if panel.error { AXES[0] } else { ACCENT }, &panel.message);
                }
                if let Some(path) = &panel.last_path
                    && ui.button("Открыть результат").clicked()
                {
                    job = Some(Job::Open(path.clone()));
                }
                if panel.tab == 2 {
                    panel.poses(ui, &p, &mut job);
                    return;
                }
                let before = (panel.plan.clone(), panel.transfer.clone());
                if ui.add(primary("Рассчитать предпросмотр")).clicked() {
                    job = Some(Job::Preview);
                }
                panel.result(ui, &mut job);
                if panel.tab == 0 {
                    panel.montage(ui, &p, rig, &mut job);
                } else {
                    panel.mapping(ui, &mut job);
                }
                if before.0 != panel.plan || before.1 != panel.transfer {
                    panel.preview = None;
                    panel.message.clear();
                }
            });
        panel.visible = open;
        if !open {
            return;
        }
        let Some(op) = job else {
            return;
        };
        if let Job::Open(path) = op {
            drop(p);
            self.open(&path);
            return;
        }
        if matches!(op, Job::Seek(_) | Job::Pose(_)) {
            drop(p);
            let mut p = shared.write().unwrap();
            if stamp != (p.source, p.clip_id, p.revision) {
                panel.error = true;
                panel.message = "Клип изменился".into();
                return;
            }
            let result = match op {
                Job::Seek(t) => {
                    self.figure.stop_frames();
                    p.set_view(stamp.1, t)
                }
                Job::Pose(action) => p.pose_library(
                    stamp.2,
                    action,
                    &panel.pose,
                    Some(panel.renamed.clone()),
                    panel.mirror,
                    panel.weight,
                ),
                _ => unreachable!(),
            };
            if result.is_ok() && matches!(op, Job::Pose("rename")) {
                panel.pose = std::mem::take(&mut panel.renamed);
            }
            panel.confirm = false;
            panel.error = result.is_err();
            panel.message = result.map_or_else(|e| e.to_string(), |_| "Готово".into());
            return;
        }
        let snap = p.scratch();
        drop(p);
        let (tx, rx) = std::sync::mpsc::channel();
        panel.task = Some(rx);
        let v = panel.transfer.clone();
        let plan = panel.plan.clone().unwrap();
        let tab = panel.tab;
        let save = if matches!(op, Job::Save(_)) {
            panel.preview.as_ref().map(|p| p.scratch())
        } else {
            None
        };
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let work = || -> anyhow::Result<Output> {
                match op {
                    Job::Map => Ok(Output::Map(
                        v.resolve(snap.rig()?, v.target_project(&snap)?.rig()?)?,
                    )),
                    Job::Preview if tab == 0 => {
                        Ok(Output::Preview(Box::new(plan.build(&snap)?), None))
                    }
                    Job::Preview => {
                        let (out, map) = v.build(&snap)?;
                        Ok(Output::Preview(Box::new(out), Some(map)))
                    }
                    Job::Save(path) => {
                        let Some(p) = save else {
                            anyhow::bail!("Повторите предпросмотр")
                        };
                        crate::production::save(&p, &path)?;
                        Ok(Output::Saved(path))
                    }
                    _ => unreachable!(),
                }
            };
            let _ = tx.send(work());
            ctx.request_repaint();
        });
    }
}
