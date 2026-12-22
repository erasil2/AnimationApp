use super::*;
use crate::cinema::{Accent, Reel};
use crate::mcp::finish;
use serde_json::{Value, json};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

#[derive(Default)]
pub(super) struct Panel {
    pub visible: bool,
    game: bool,
    stamp: Option<(u64, usize, u64)>,
    draft: Option<Reel>,
    key: usize,
    effect: usize,
    seconds: f32,
    play: bool,
    preview: Option<Receiver<anyhow::Result<Vec<u8>>>>,
    texture: Option<egui::TextureHandle>,
    last: Option<(Reel, f32)>,
    job: Option<Receiver<anyhow::Result<Value>>>,
    pub(super) report: Option<Value>,
    message: String,
    fps: u32,
    size: usize,
    mm: f32,
    deg: f32,
    paths: Vec<PathBuf>,
    all: bool,
    looped: bool,
    root: usize,
    custom_root: bool,
    pinned: Vec<usize>,
}
enum Action {
    Save,
    Clear,
    Run(&'static str, Value),
}
fn value(ui: &mut egui::Ui, label: &str, v: &mut f32, hi: f32, step: f64) {
    ui.label(label);
    ui.add(
        egui::DragValue::new(v)
            .range(0.0..=hi)
            .speed(step)
            .max_decimals(5),
    );
}
fn signed(ui: &mut egui::Ui, label: &str, v: &mut f32, speed: f64) {
    ui.label(label);
    ui.add(egui::DragValue::new(v).speed(speed).max_decimals(4));
}
fn destination(name: &str, ext: &str) -> Option<PathBuf> {
    rfd::FileDialog::new()
        .add_filter(ext, &[ext])
        .set_file_name(format!("{name}.{ext}"))
        .save_file()
}
impl Panel {
    pub(super) fn busy(&self) -> bool {
        self.job.is_some()
    }
    fn poll(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.job {
            match rx.try_recv() {
                Ok(result) => {
                    self.job = None;
                    match result {
                        Ok(v) => {
                            self.message = v["path"]
                                .as_str()
                                .map(|s| format!("Сохранено · {s}"))
                                .unwrap_or_else(|| "Проверка завершена".into());
                            self.report = Some(v);
                        }
                        Err(e) => self.message = e.to_string(),
                    }
                }
                Err(TryRecvError::Disconnected) => {
                    self.job = None;
                    self.message = "Операция прервана".into();
                }
                _ => {}
            }
        }
        if let Some(rx) = &self.preview {
            match rx.try_recv() {
                Ok(r) => {
                    self.preview = None;
                    match r {
                        Ok(rgb) => {
                            self.texture = Some(ctx.load_texture(
                                "Camera",
                                egui::ColorImage::from_rgb([288, 288], &rgb),
                                egui::TextureOptions::LINEAR,
                            ))
                        }
                        Err(e) => self.message = e.to_string(),
                    }
                }
                Err(TryRecvError::Disconnected) => self.preview = None,
                _ => {}
            }
        }
    }
    fn camera(&mut self, ui: &mut egui::Ui, p: &Project, action: &mut Option<Action>) {
        let s = self.draft.as_mut().unwrap();
        let d = p.duration();
        ui.horizontal_wrapped(|ui| {
            if ui.button("По событиям Impact").clicked()
                && let Ok(v) = Reel::preset(p)
            {
                *s = v;
                self.key = 0;
                self.effect = 0;
            }
            if ui.button("Вернуть").clicked()
                && let Some(v) = p.reel()
            {
                *s = v.clone();
            }
            if ui.add(primary("Применить камеру")).clicked() {
                *action = Some(Action::Save);
            }
            if ui
                .add_enabled(p.reel().is_some(), egui::Button::new("Убрать трек"))
                .clicked()
            {
                *action = Some(Action::Clear);
            }
        });
        if p.reel() != Some(s) {
            ui.colored_label(
                GOLD,
                "Черновик · примените камеру перед сохранением проекта",
            );
        }
        let valid = s.validate(d);
        if let Err(e) = &valid {
            ui.colored_label(AXES[0], e.to_string());
            self.play = false;
        }
        if valid.is_ok() {
            let total = s.duration(d);
            if self.play {
                self.seconds = (self.seconds + ui.input(|i| i.stable_dt).min(0.1)) % total;
                ui.ctx().request_repaint();
            }
            self.seconds = self.seconds.clamp(0., total);
            ui.horizontal_wrapped(|ui| {
                if ui
                    .button(if self.play {
                        "Стоп"
                    } else {
                        "Смотреть ролик"
                    })
                    .clicked()
                {
                    self.play = !self.play;
                }
                if ui
                    .add(egui::Slider::new(&mut self.seconds, 0.0..=total).suffix(" с"))
                    .changed()
                {
                    self.play = false;
                }
                if ui.button("Курсор сцены").clicked() {
                    self.seconds = s.display_at(p.time);
                    self.play = false;
                }
            });
            let shot = s.sample(d, self.seconds);
            if self.preview.is_none()
                && self
                    .last
                    .as_ref()
                    .is_none_or(|(v, t)| v != s || *t != self.seconds)
            {
                let (tx, rx) = channel();
                self.preview = Some(rx);
                let t = self.seconds;
                let draft = s.clone();
                self.last = Some((draft.clone(), t));
                let snap = p.scratch();
                let ctx = ui.ctx().clone();
                std::thread::spawn(move || {
                    let _ = tx.send(finish::frame(&snap, &draft, t, 288));
                    ctx.request_repaint();
                });
            }
            ui.horizontal(|ui|{
                if let Some(img)=&self.texture{ui.image((img.id(),Vec2::splat(236.)));}else{ui.allocate_space(Vec2::splat(236.));}
                ui.vertical(|ui|{
                    ui.strong(format!("План {}   ·   {:.2}×",shot.cut_index+1,shot.speed));
                    ui.label(format!("Клип {:.3} / {d:.3} с",shot.source_seconds));
                    ui.label(format!("Показ {:.3} / {total:.3} с",self.seconds));
                    if shot.frozen{ui.colored_label(GOLD,"Стоп-кадр");}
                    if ui.button("Кадр PNG…").clicked() && let Some(path)=destination("Impact","png"){
                        *action=Some(Action::Run("render_cinematic",json!({"path":path,"size":self.size,"display_seconds":self.seconds,"reel":s})));
                    }
                    if ui.button("Ролик AVI…").clicked() && let Some(path)=destination("Shot","avi"){
                        *action=Some(Action::Run("render_cinematic",json!({"path":path,"size":self.size,"fps":self.fps,"reel":s})));
                    }
                    ui.label("Размер · пиксели");
                    ui.add(egui::DragValue::new(&mut self.size).range(128..=1024));
                    if ui.button("+ Ключ камеры").clicked(){
                        let mut k=shot.camera;k.center_m-=shot.shake_m;k.cut=false;
                        let i=s.keys.partition_point(|v|v.time_seconds<k.time_seconds);
                        if !s.keys.iter().any(|v|(v.time_seconds-k.time_seconds).abs()<0.00001){s.keys.insert(i,k);self.key=i;}
                    }
                    if ui.button("+ Акцент").clicked(){
                        let mut e=Accent::new(shot.source_seconds);e.before_seconds=0.;e.after_seconds=0.;
                        self.effect=s.accents.partition_point(|v|v.time_seconds<e.time_seconds);
                        s.accents.insert(self.effect,e);
                    }
                });
            });
        }
        ui.separator();
        ui.strong("Ключи камеры · время клипа");
        self.key = self.key.min(s.keys.len() - 1);
        ui.horizontal_wrapped(|ui| {
            for (i, k) in s.keys.iter().enumerate() {
                if ui
                    .selectable_label(
                        self.key == i,
                        format!("{}{:.3}", if k.cut { "▎" } else { "" }, k.time_seconds),
                    )
                    .clicked()
                {
                    self.key = i;
                    self.seconds = s.display_at(k.time_seconds);
                    self.play = false;
                }
            }
        });
        let k = &mut s.keys[self.key];
        ui.horizontal_wrapped(|ui| {
            value(ui, "Время", &mut k.time_seconds, d, 0.005);
            value(ui, "Высота · м", &mut k.height_m, 10000., 0.01);
            ui.checkbox(&mut k.cut, "Склейка");
        });
        ui.horizontal_wrapped(|ui| {
            signed(ui, "Поворот", &mut k.yaw_deg, 0.25);
            signed(ui, "Наклон", &mut k.pitch_deg, 0.25);
            signed(ui, "Крен", &mut k.roll_deg, 0.25);
        });
        ui.horizontal_wrapped(|ui| {
            for (i, label) in ["Центр X", "Y", "Z"].iter().enumerate() {
                signed(ui, label, &mut k.center_m[i], 0.005);
            }
        });
        if ui
            .add_enabled(s.keys.len() > 1, egui::Button::new("Удалить ключ камеры"))
            .clicked()
        {
            s.keys.remove(self.key);
        }
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.strong("Акценты");
            for (i, e) in s.accents.iter().enumerate() {
                if ui
                    .selectable_label(self.effect == i, format!("Удар {:.3}", e.time_seconds))
                    .clicked()
                {
                    self.effect = i;
                    self.seconds = s.display_at(e.time_seconds) + e.freeze_seconds * 0.5;
                    self.play = false;
                }
            }
        });
        self.effect = self.effect.min(s.accents.len().saturating_sub(1));
        if let Some(e) = s.accents.get_mut(self.effect) {
            ui.horizontal_wrapped(|ui| {
                value(ui, "Удар", &mut e.time_seconds, d, 0.005);
                value(ui, "До · с", &mut e.before_seconds, d, 0.005);
                value(ui, "После", &mut e.after_seconds, d, 0.005);
                value(ui, "Скорость ×", &mut e.speed, 1., 0.01);
            });
            ui.horizontal_wrapped(|ui| {
                value(ui, "Стоп · с", &mut e.freeze_seconds, 3., 0.005);
                value(ui, "Встряска · м", &mut e.shake_m, 1., 0.001);
                value(ui, "Длительность", &mut e.shake_seconds, 3., 0.005);
            });
            if ui.small_button("Убрать акцент").clicked() {
                s.accents.remove(self.effect);
            }
        }
        ui.horizontal(|ui| value(ui, "След клинка · с", &mut s.trail_seconds, 0.75, 0.005));
    }

    fn delivery(
        &mut self,
        ui: &mut egui::Ui,
        p: &Project,
        selected: Option<usize>,
        action: &mut Option<Action>,
    ) {
        ui.strong("Оптимизация активного клипа");
        ui.horizontal_wrapped(|ui| {
            value(ui, "Допуск · мм", &mut self.mm, 100., 0.05);
            value(ui, "Угол · °", &mut self.deg, 15., 0.01);
        });
        ui.horizontal_wrapped(|ui| {
            let mut args = json!({"fps":self.fps,"position_m":self.mm*0.001,"angle_deg":self.deg});
            if ui.button("Оценить сокращение").clicked() {
                *action = Some(Action::Run("optimize_animation", args.clone()));
            }
            if ui.button("Сохранить FK…").clicked()
                && let Some(path) = destination("Game", "animproj")
            {
                args["path"] = json!(path);
                *action = Some(Action::Run("optimize_animation", args));
            }
            if ui.button("Измерить ошибку…").clicked()
                && let Some(path) = rfd::FileDialog::new()
                    .add_filter("Проект", &["animproj"])
                    .pick_file()
            {
                *action = Some(Action::Run(
                    "measure_animation_error",
                    json!({"fps":self.fps,"path":path}),
                ));
            }
        });
        ui.weak("Допуск проверяется на ключах и между отсчётами. Для дальнейшего редактирования оставьте исходный проект.");
        ui.separator();
        ui.strong("Контакты и циклы");
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.all, "Все клипы проекта");
            ui.checkbox(&mut self.looped, "Проверять стык петли");
        });
        ui.horizontal_wrapped(|ui| {
            if ui.button("+ Проекты…").clicked()
                && let Some(paths) = rfd::FileDialog::new()
                    .add_filter("Проекты", &["animproj"])
                    .pick_files()
            {
                self.paths.extend(paths);
                self.paths.sort();
                self.paths.dedup();
            }
            ui.label(format!("Ещё файлов · {}", self.paths.len()));
            if ui.small_button("Очистить").clicked() {
                self.paths.clear();
            }
        });
        if let Some(i) = selected
            && p.rig()
                .is_ok_and(|r| r.nodes.get(i).is_some_and(|n| n.joint))
        {
            let mut on = self.pinned.contains(&i);
            if ui
                .checkbox(
                    &mut on,
                    format!("Проверить опору · {}", p.rig().unwrap().nodes[i].name),
                )
                .changed()
            {
                if on {
                    self.pinned.push(i);
                } else {
                    self.pinned.retain(|v| *v != i);
                }
            }
        }
        if !self.pinned.is_empty() {
            ui.label(format!("ID опор · {:?}", self.pinned));
        }
        let mut args = json!({"fps":self.fps});
        if !self.all {
            args["clip_ids"] = json!([p.clip_id]);
        }
        if ui.add(primary("Проверить клипы")).clicked() {
            let mut audit = args.clone();
            audit["projects"] = json!(self.paths);
            audit["looped"] = json!(self.looped);
            audit["planted_nodes"] = json!(self.pinned);
            *action = Some(Action::Run("audit_clips", audit));
        }
        ui.separator();
        ui.strong("Игровые данные · JSON");
        ui.weak("События, окна ударов, комбо и прерываний, опоры и движение корня. Только клипы текущего проекта.");
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.custom_root, "Указать корень");
            if self.custom_root {
                ui.add(egui::DragValue::new(&mut self.root));
                if ui.button("Из сцены").clicked()
                    && let Some(i) = selected
                {
                    self.root = i;
                }
                args["root_id"] = json!(self.root);
            }
            if ui.button("Экспорт JSON…").clicked()
                && let Some(path) = destination("Gameplay", "json")
            {
                args["path"] = json!(path);
                *action = Some(Action::Run("export_gameplay_json", args));
            }
        });
        if let Some(r) = &self.report {
            ui.separator();
            if let Some(count) = r["output_keys"].as_u64() {
                ui.strong(format!(
                    "Исходные ключи {}   ·   Плотная FK {}   →   {count}",
                    r["source_track_keys"], r["dense_fk_keys"]
                ));
            }
            if let Some(e) = r.get("error") {
                ui.label(format!(
                    "{} отсчётов · суставы {:.3} мм · клинок {:.3} мм · угол {:.4}°",
                    e["samples"],
                    1000. * e["max_position_m"].as_f64().unwrap_or(0.),
                    1000. * e["max_blade_m"].as_f64().unwrap_or(0.),
                    e["max_angle_deg"].as_f64().unwrap_or(0.)
                ));
            }
            if let Some(rows) = r["clips"].as_array() {
                for c in rows {
                    let passed = c["passed"] == true;
                    let label = c["project"]
                        .as_str()
                        .or_else(|| c["name"].as_str())
                        .unwrap_or("Клип");
                    ui.colored_label(
                        if passed { ACCENT } else { GOLD },
                        format!(
                            "{label} · {} · стык {:.3} мм / {:.3}°",
                            if passed {
                                "Пройдено"
                            } else {
                                "Есть замечания"
                            },
                            1000. * c["seam"]["position_m"].as_f64().unwrap_or(0.),
                            c["seam"]["rotation_deg"].as_f64().unwrap_or(0.)
                        ),
                    );
                    if let Some(error) = c["error"].as_str() {
                        ui.label(error);
                    }
                    for field in ["issues", "contact_issues"] {
                        if let Some(issues) = c[field].as_array() {
                            for issue in issues.iter().take(8) {
                                ui.label(format!(
                                    "{} · {:.4} с",
                                    issue["type"],
                                    issue["time_seconds"].as_f64().unwrap_or_default()
                                ));
                            }
                        }
                    }
                    if c["anchors"].is_object() {
                        ui.label(format!(
                            "Отклонение опор {:.3} мм",
                            c["anchors"]["max_contact_error_m"]
                                .as_f64()
                                .unwrap_or_default()
                                * 1000.
                        ));
                    }
                    if let Some(h) = c["hits"].as_array() {
                        ui.label(format!("Попаданий · {}", h.len()));
                    }
                }
            }
        }
    }
}
impl Viewer {
    pub(super) fn finish_window(&mut self, ctx: &egui::Context) {
        self.finish.poll(ctx);
        if self.blocked() || !self.finish.visible {
            return;
        }
        let shared = self.project.clone();
        let p = shared.read().unwrap();
        let panel = &mut self.finish;
        let mut open = true;
        let mut action = None;
        egui::Window::new("Камера и подготовка к игре")
            .open(&mut open)
            .default_width(550.)
            .default_height(730.)
            .max_width(ctx.screen_rect().width() * 0.95)
            .max_height(ctx.screen_rect().height() * 0.88)
            .vscroll(true)
            .show(ctx, |ui| {
                let Some(clip) = p.clip_id else {
                    ui.label("Выберите клип");
                    return;
                };
                if panel.busy() {
                    ui.spinner();
                    ui.label("Обработка копии проекта…");
                    return;
                }
                if panel.stamp != Some((p.source, clip, p.revision)) {
                    let draft = if let Some(v) = p.reel() {
                        v.clone()
                    } else {
                        match Reel::preset(&p) {
                            Ok(v) => v,
                            Err(e) => {
                                ui.label(e.to_string());
                                return;
                            }
                        }
                    };
                    *panel = Panel {
                        visible: true,
                        stamp: Some((p.source, clip, p.revision)),
                        game: panel.game,
                        draft: Some(draft),
                        mm: 2.,
                        deg: 0.25,
                        fps: 60,
                        size: 480,
                        all: true,
                        ..Default::default()
                    };
                }
                if self.figure.active() || p.has_window_preview() || p.has_pose_overrides() {
                    ui.label("Завершите правку позы или запись");
                    return;
                }
                ui.horizontal_wrapped(|ui| {
                    ui.selectable_value(&mut panel.game, false, "Камера и эффекты");
                    ui.selectable_value(&mut panel.game, true, "Подготовка к игре");
                    ui.label("FPS");
                    ui.add(egui::DragValue::new(&mut panel.fps).range(1..=240));
                });
                if !panel.message.is_empty() {
                    ui.colored_label(GOLD, &panel.message);
                }
                if panel.game {
                    panel.play = false;
                    panel.delivery(ui, &p, self.selected, &mut action);
                } else {
                    panel.camera(ui, &p, &mut action);
                }
            });
        panel.visible = open;
        if !open {
            panel.play = false;
            return;
        }
        let Some(action) = action else {
            return;
        };
        panel.play = false;
        let stamp = (p.source, p.clip_id, p.revision);
        match action {
            Action::Save | Action::Clear => {
                let reel = if matches!(action, Action::Save) {
                    panel.draft.clone()
                } else {
                    None
                };
                drop(p);
                let mut p = shared.write().unwrap();
                if stamp != (p.source, p.clip_id, p.revision) {
                    panel.message = "Проект изменился".into();
                    return;
                }
                match p.set_reel(stamp.2, reel) {
                    Ok(()) => {
                        panel.stamp = Some((p.source, p.clip_id.unwrap(), p.revision));
                        panel.message = "Трек обновлён · сохраните проект".into();
                    }
                    Err(e) => panel.message = e.to_string(),
                }
            }
            Action::Run(name, args) => {
                let mut snap = p.scratch();
                snap.revision = p.revision;
                let ctx = ctx.clone();
                let (tx, rx) = channel();
                panel.job = Some(rx);
                panel.report = None;
                panel.message.clear();
                std::thread::spawn(move || {
                    let _ = tx.send(finish::run(&snap, name, &args));
                    ctx.request_repaint();
                });
            }
        }
    }
}
