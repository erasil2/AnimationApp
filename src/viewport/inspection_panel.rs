use super::*;
use crate::mcp::inspection;
use serde_json::{Value, json};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

type Job = anyhow::Result<(Value, Option<egui::ColorImage>)>;
pub(super) struct Panel {
    pub visible: bool,
    busy: Option<Receiver<Job>>,
    result: Option<Value>,
    error: Option<String>,
    image: Option<egui::TextureHandle>,
    pub(super) folder: Option<PathBuf>,
    baseline: Option<PathBuf>,
    view: &'static str,
    samples: usize,
    bones: bool,
    hitboxes: bool,
    balance: bool,
    looped: bool,
    pinned: bool,
    range: bool,
    last: usize,
    origin: u64,
}
impl Default for Panel {
    fn default() -> Self {
        Self {
            visible: false,
            busy: None,
            result: None,
            error: None,
            image: None,
            folder: None,
            baseline: None,
            view: "3d",
            samples: 8,
            bones: false,
            hitboxes: false,
            balance: false,
            looped: false,
            pinned: false,
            range: false,
            last: 0,
            origin: 0,
        }
    }
}
const LABELS: [&str; 5] = [
    "Контрольная точка",
    "Раскадровка",
    "Видео AVI",
    "Диагностика",
    "Сравнить A/B",
];

impl Panel {
    pub(super) fn running(&self) -> bool {
        self.busy.is_some()
    }
    fn submit(
        &mut self,
        p: &Project,
        mode: usize,
        mut args: Value,
        ctx: &egui::Context,
    ) -> anyhow::Result<()> {
        let snapshot = inspection::snapshot(p)?;
        args["revision"] = json!(p.revision);
        self.origin = p.source;
        self.last = mode;
        self.result = None;
        self.image = None;
        let (tx, rx) = channel();
        let context = ctx.clone();
        std::thread::Builder::new()
            .name("clip review".into())
            .spawn(move || {
                let job = (|| -> Job {
                    let result = inspection::run(&snapshot, inspection::TOOLS[mode], &args)?;
                    let img = if mode == 1 || mode == 4 {
                        let rgb = image::open(result["path"].as_str().unwrap())?.into_rgb8();
                        Some(egui::ColorImage::from_rgb(
                            [rgb.width() as usize, rgb.height() as usize],
                            &rgb,
                        ))
                    } else {
                        None
                    };
                    Ok((result, img))
                })();
                let _ = tx.send(job);
                context.request_repaint();
            })?;
        self.busy = Some(rx);
        Ok(())
    }
    fn poll(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.busy else { return };
        let job = match rx.try_recv() {
            Ok(job) => job,
            Err(TryRecvError::Empty) => return,
            Err(_) => Err(anyhow::anyhow!("Проверка прервана")),
        };
        self.busy = None;
        match job {
            Ok((v, img)) => {
                if self.last == 0 {
                    self.baseline = v["path"].as_str().map(PathBuf::from);
                }
                self.image = img.map(|i| ctx.load_texture("Motion review", i, Default::default()));
                self.result = Some(v);
            }
            Err(e) => self.error = Some(format!("{e:#}")),
        }
    }
}

fn issue_title(code: &str) -> &str {
    match code {
        "weight_shift" => "Перенос веса",
        "outside_support" => "Вне опоры",
        "anchor_error" => "Ошибка контакта",
        "anchor_rotation" => "Поворот контакта",
        "collision" => "Коллизия",
        "joint_limit" => "Ограничение сустава",
        "ik_residual" => "Отклонение IK",
        "turn_rate" => "Скорость поворота",
        "speed" => "Скорость",
        "jitter" => "Дрожание",
        "contact_drift" => "Смещение опоры",
        "loop_position" => "Стык цикла · положение",
        "loop_rotation" => "Стык цикла · поворот",
        _ => code,
    }
}

impl Viewer {
    pub(super) fn inspection_window(&mut self, ctx: &egui::Context) {
        self.inspection.poll(ctx);
        if !self.inspection.visible || self.blocked() {
            return;
        }
        let shared = self.project.clone();
        let p = shared.read().unwrap();
        let blocked = self.figure.active() || p.has_pose_overrides() || p.has_window_preview();
        let fps = self.figure.fps;
        let range = self.figure.range(&p);
        let panel = &mut self.inspection;
        let mut open = true;
        let mut seek = None;
        let mut restore = None;
        let mut requested = None;
        egui::Window::new("Проверка анимации")
            .open(&mut open)
            .default_width(620.)
            .default_height(640.)
            .resizable(true)
            .max_width(ctx.screen_rect().width() * 0.94)
            .max_height(ctx.screen_rect().height() * 0.82)
            .vscroll(true)
            .show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(format!("Клип  ·  {:.2} с   /   {} FPS", p.duration(), fps));
                    if self.figure.enabled {
                        ui.checkbox(
                            &mut panel.range,
                            format!("Отрезок {:.2}–{:.2} с", range.0, range.1),
                        );
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    for (v, title) in [
                        ("3d", "3D"),
                        ("front", "Спереди"),
                        ("side", "Сбоку"),
                        ("top", "Сверху"),
                    ] {
                        ui.selectable_value(&mut panel.view, v, title);
                    }
                    ui.separator();
                    ui.checkbox(&mut panel.bones, "Кости");
                    ui.checkbox(&mut panel.hitboxes, "Хитбоксы");
                    ui.checkbox(&mut panel.balance, "Опоры и масса");
                });
                ui.horizontal_wrapped(|ui| {
                    ui.add(
                        egui::DragValue::new(&mut panel.samples)
                            .range(2..=24)
                            .prefix("Поз в PNG  "),
                    );
                    ui.checkbox(&mut panel.looped, "Стык цикла");
                    if let Some(node) = self.selected.and_then(|id| p.rig.as_ref()?.nodes.get(id)) {
                        ui.checkbox(&mut panel.pinned, format!("Опора · {}", node.name))
                            .on_hover_text("Проверить неподвижность сустава на всём отрезке");
                    }
                });
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    if ui.small_button("Папка результатов…").clicked()
                        && let Some(dir) = rfd::FileDialog::new().pick_folder()
                    {
                        panel.folder = Some(dir);
                    }
                    if let Some(dir) = &panel.folder {
                        ui.weak(dir.display().to_string());
                        if ui.small_button("Спрашивать путь").clicked() {
                            panel.folder = None;
                        }
                    } else {
                        ui.weak("Выбирать имя при сохранении");
                    }
                });
                if blocked {
                    ui.colored_label(
                        Color32::LIGHT_RED,
                        "Завершите запись или примените временную позу.",
                    );
                }
                ui.add_enabled_ui(!blocked && !panel.running(), |ui| {
                    ui.horizontal_wrapped(|ui| {
                        for i in [3, 1, 2, 0, 4] {
                            if ui
                                .add_enabled(
                                    i == 0 || p.duration() > 0.,
                                    egui::Button::new(LABELS[i]),
                                )
                                .clicked()
                            {
                                requested = Some(i);
                            }
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        if ui.small_button("Выбрать версию A…").clicked()
                            && let Some(path) = rfd::FileDialog::new()
                                .add_filter("AnimationApp", &["animproj"])
                                .pick_file()
                        {
                            panel.baseline = Some(path);
                        }
                        if let Some(b) = &panel.baseline {
                            ui.label(b.file_name().unwrap_or_default().to_string_lossy())
                                .on_hover_text(b.display().to_string());
                            if ui.small_button("Открыть A…").clicked() {
                                restore = Some(b.clone());
                            }
                        } else {
                            ui.weak("Создайте точку или выберите .animproj для сравнения");
                        }
                    });
                });
                if panel.running() {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(format!("{}…", LABELS[panel.last]));
                    });
                }
                if let Some(e) = &panel.error {
                    ui.colored_label(Color32::LIGHT_RED, e);
                }
                if let Some(r) = &panel.result {
                    ui.separator();
                    ui.strong(format!("Готово  /  {}", LABELS[panel.last]));
                    if let Some(path) = r["path"].as_str() {
                        if ui.small_button("Копировать путь").clicked() {
                            ctx.copy_text(path.to_owned());
                        }
                        ui.label(path);
                    }
                    let current = p.source == panel.origin
                        && r["revision"] == p.revision
                        && r["clip_id"] == json!(p.clip_id);
                    if !current {
                        ui.colored_label(
                            Color32::LIGHT_YELLOW,
                            "Клип изменён. Выполните проверку ещё раз.",
                        );
                    }
                    if let Some(issues) = r["issues"].as_array() {
                        ui.label(format!(
                            "Замечаний {}   /   Ошибок {}   /   Пик {:.2} м/с",
                            r["issue_count"],
                            r["errors"],
                            r["peak_speed_m_s"].as_f64().unwrap()
                        ));
                        if r["collision_checks_enabled"] == false {
                            ui.weak("Нет активных пар коллизий");
                        }
                        if r["truncated"] == true {
                            ui.weak("Показаны первые 512 замечаний");
                        }
                        for issue in issues {
                            let t = issue["time_seconds"].as_f64().unwrap() as f32;
                            ui.horizontal_wrapped(|ui| {
                                if ui
                                    .add_enabled(
                                        current && !blocked,
                                        egui::Button::new(format!("{t:.3} с")),
                                    )
                                    .clicked()
                                {
                                    seek = Some(t);
                                }
                                let ink = if issue["severity"] == "error" {
                                    Color32::LIGHT_RED
                                } else {
                                    Color32::LIGHT_YELLOW
                                };
                                ui.colored_label(ink, issue_title(issue["type"].as_str().unwrap()));
                                ui.label(format!(
                                    "{}   {:.3} / {:.3} {}",
                                    issue["bone"].as_str().unwrap(),
                                    issue["value"].as_f64().unwrap(),
                                    issue["threshold"].as_f64().unwrap(),
                                    issue["unit"].as_str().unwrap()
                                ));
                                if let Some(target) = issue["target"].as_str() {
                                    ui.label(format!("→ {target}"));
                                }
                            });
                        }
                    }
                    if panel.last == 4 {
                        ui.label(format!(
                            "A  сохранённая   /   B  текущая    ·    Пик {:.3} м   {:.1}°",
                            r["max_position_m"].as_f64().unwrap(),
                            r["max_rotation_deg"].as_f64().unwrap()
                        ));
                    }
                    if let Some(img) = &panel.image {
                        let size = img.size_vec2();
                        ui.horizontal_wrapped(|ui| {
                            for s in r["times_seconds"].as_array().unwrap() {
                                let t = s.as_f64().unwrap() as f32;
                                if ui
                                    .add_enabled(
                                        current && !blocked,
                                        egui::Button::new(format!("{t:.2} с")),
                                    )
                                    .clicked()
                                {
                                    seek = Some(t);
                                }
                            }
                        });
                        ui.image((img.id(), size * (ui.available_width() / size.x).min(1.)));
                    }
                    if panel.last == 2 {
                        ui.label(format!(
                            "MJPEG  ·  {} кадров  ·  {} FPS",
                            r["frame_count"], r["fps"]
                        ));
                    }
                }
            });
        panel.visible = open;
        if let Some(i) = requested {
            let mut a = json!({});
            if i != 0 {
                a["fps"] = json!(fps);
                if self.figure.enabled && panel.range {
                    a["from_seconds"] = json!(range.0);
                    a["to_seconds"] = json!(range.1);
                }
            }
            if i == 3 {
                a["looped"] = json!(panel.looped);
                if panel.pinned
                    && let Some(node) = self.selected
                {
                    a["planted_nodes"] = json!([node]);
                }
            } else {
                if i == 4 {
                    if panel.baseline.is_none() {
                        panel.baseline = rfd::FileDialog::new()
                            .add_filter("AnimationApp", &["animproj"])
                            .pick_file();
                    }
                    let Some(path) = &panel.baseline else { return };
                    a["baseline_path"] = json!(path);
                }
                if i != 0 {
                    a["view"] = json!(panel.view);
                    a["bones"] =
                        json!(panel.bones || p.rig.as_ref().is_some_and(|r| r.surfaces.is_empty()));
                    a["hitboxes"] = json!(panel.hitboxes);
                    a["balance"] = json!(panel.balance);
                    if i != 2 {
                        a["samples"] = json!(panel.samples);
                    }
                }
                let ext = match i {
                    0 => "animproj",
                    2 => "avi",
                    _ => "png",
                };
                let kind = ["checkpoint", "sheet", "video", "report", "compare"][i];
                let base = format!("{kind}-r{}", p.revision);
                let path = if let Some(dir) = &panel.folder {
                    let Some(path) = (1..=9999)
                        .map(|n| dir.join(format!("{base}-{n:03}.{ext}")))
                        .find(|p| !p.exists())
                    else {
                        panel.error = Some("Выберите другую папку для результата".into());
                        return;
                    };
                    path
                } else {
                    let Some(path) = rfd::FileDialog::new()
                        .add_filter(ext, &[ext])
                        .set_file_name(format!("{base}.{ext}"))
                        .save_file()
                    else {
                        return;
                    };
                    path
                };
                a["path"] = json!(path);
            }
            panel.error = panel.submit(&p, i, a, ctx).err().map(|e| e.to_string());
        }
        let stamp = (p.source, p.revision, p.clip_id);
        drop(p);
        if let Some(t) = seek {
            let mut p = shared.write().unwrap();
            if (p.source, p.revision, p.clip_id) == stamp && p.set_view(stamp.2, t).is_ok() {
                self.figure.stop_frames();
            }
        }
        if let Some(path) = restore {
            self.open(&path);
        }
    }
}
