use super::*;
use crate::edit_panel::Stamp;
use std::sync::mpsc::{self, Receiver, TryRecvError};

pub(super) enum Intent {
    Avatar(bool),
    Open(PathBuf, bool),
    Close,
    Save(bool),
    Export,
}

struct Import {
    path: PathBuf,
    pose_on_open: bool,
    revision: u64,
    result: Receiver<anyhow::Result<(Rig, Option<project_file::SavedState>)>>,
}

#[derive(Default)]
pub(super) struct Workflow {
    pub(super) pose_source: Option<u64>,
    pub(super) choosing: bool,
    pending: Option<(Intent, Stamp)>,
    loading: Option<Import>,
    closing: bool,
}

impl Viewer {
    pub(super) fn blocked(&self) -> bool {
        self.files.choosing || self.files.pending.is_some() || self.files.loading.is_some()
    }

    pub(super) fn open(&mut self, path: &Path) {
        self.request(Intent::Open(path.into(), false));
    }

    pub(super) fn request(&mut self, intent: Intent) {
        if self.blocked() {
            return;
        }
        if self.figure.active() {
            self.error =
                Some("Store or discard the pending pose, take or transition first.".into());
            return;
        }
        if self.finish.busy()
            && matches!(intent, Intent::Close | Intent::Avatar(_) | Intent::Open(..))
        {
            self.finish.visible = true;
            self.error = Some("Дождитесь окончания подготовки клипа.".into());
            return;
        }
        if self.production.busy()
            && matches!(intent, Intent::Close | Intent::Avatar(_) | Intent::Open(..))
        {
            self.production.visible = true;
            self.error = Some("Дождитесь завершения монтажа.".into());
            return;
        }
        if self.graph_bake.is_some()
            && matches!(intent, Intent::Close | Intent::Avatar(_) | Intent::Open(..))
        {
            self.graph.visible = true;
            self.error = Some("Дождитесь сохранения копии FK.".into());
            return;
        }
        if self.inspection.running()
            && matches!(intent, Intent::Close | Intent::Avatar(_) | Intent::Open(..))
        {
            self.inspection.visible = true;
            self.error = Some("Дождитесь завершения проверки анимации.".into());
            return;
        }
        if self.export.running()
            && matches!(intent, Intent::Close | Intent::Avatar(_) | Intent::Open(..))
        {
            self.export.open();
            self.error = Some(
                "Wait for the export to finish before closing or replacing the project.".into(),
            );
            return;
        }
        let mut p = self.project.write().unwrap();
        let draft = self.editor.draft_action(&p, self.selected).is_some();
        let replace = matches!(intent, Intent::Open(..) | Intent::Avatar(_) | Intent::Close);
        if replace || draft {
            p.playing = false;
        }
        let stamp = Stamp::new(&p);
        let ask = draft || (replace && p.dirty);
        drop(p);
        if ask {
            self.files.pending = Some((intent, stamp));
        } else {
            self.proceed(intent, stamp, false);
        }
    }

    fn proceed(&mut self, intent: Intent, stamp: Stamp, save_first: bool) {
        let save = save_first || matches!(intent, Intent::Save(_));
        let path = if save {
            let current = self.project.read().unwrap().path.clone();
            if current.is_some() && !matches!(intent, Intent::Save(true)) {
                current
            } else {
                let mut picker =
                    rfd::FileDialog::new().add_filter("AnimationApp project", &["animproj"]);
                if let Some(path) = current.as_ref().and_then(|p| p.parent()) {
                    picker = picker.set_directory(path);
                }
                let Some(path) = picker
                    .set_file_name(
                        current
                            .as_ref()
                            .and_then(|p| p.file_name())
                            .and_then(|s| s.to_str())
                            .unwrap_or("animation.animproj"),
                    )
                    .save_file()
                else {
                    return;
                };
                Some(if path.extension().is_none() {
                    path.with_extension("animproj")
                } else {
                    path
                })
            }
        } else {
            None
        };
        let mut p = self.project.write().unwrap();
        if Stamp::new(&p) != stamp {
            self.error = Some(
                "The project or playhead changed. Review the current pose and try again.".into(),
            );
            return;
        }
        self.error = None;
        if save || matches!(intent, Intent::Export) {
            let revision = p.revision;
            if let Some(action) = self.editor.draft_action(&p, self.selected)
                && let Err(err) = action.apply(&mut p, revision)
            {
                self.error = Some(format!("Could not apply preview: {err:#}"));
                return;
            }
        }
        if let Some(path) = path {
            if let Err(err) = p.save(&path) {
                self.error = Some(format!("Save failed: {err:#}"));
                return;
            }
            self.notice = Some(format!("Saved {}", path.display()));
        }
        match intent {
            Intent::Save(_) => {}
            Intent::Export => self.export.open(),
            Intent::Close => self.files.closing = true,
            Intent::Avatar(r15) => match create_avatar(&mut p, r15) {
                Ok(()) => {
                    self.notice =
                        Some("Поза готова к съёмке. Измените её и нажмите «Снять кадр».".into())
                }
                Err(e) => self.error = Some(format!("{e:#}")),
            },
            Intent::Open(path, pose_on_open) => {
                let (tx, result) = mpsc::channel();
                let file = path.clone();
                std::thread::spawn(move || {
                    let _ = tx.send(project_file::open(&file));
                });
                self.files.loading = Some(Import {
                    path,
                    pose_on_open,
                    revision: p.revision,
                    result,
                });
            }
        }
    }

    pub(super) fn dialogs(&mut self, ctx: &egui::Context) {
        self.avatar_picker(ctx);
        if let Some((intent, stamp)) = self.files.pending.take() {
            let p = self.project.read().unwrap();
            let draft = self.editor.draft_action(&p, self.selected).is_some();
            let replace = matches!(intent, Intent::Open(..) | Intent::Avatar(_) | Intent::Close);
            let label = match intent {
                Intent::Export => "Apply & export…",
                Intent::Save(_) => "Apply & save",
                _ if draft => "Apply & save",
                _ => "Save changes",
            };
            let mut choice = None;
            let modal = egui::Modal::new(egui::Id::new("confirm-project")).show(ctx, |ui| {
                ui.set_width(390.);
                ui.heading(if draft {
                    "Apply the pose preview?"
                } else {
                    "Save changes?"
                });
                if draft {
                    ui.label(if p.clip_id.is_some() {
                        "Applying records a key at the current time."
                    } else {
                        "Applying updates the controller's default pose."
                    });
                }
                if replace {
                    ui.label(if matches!(intent, Intent::Close) {
                        "Discarding will close the editor without saving."
                    } else {
                        "Discarding will replace this project without saving."
                    });
                }
                ui.add_space(6.);
                ui.horizontal_wrapped(|ui| {
                    if ui.add(primary(label)).clicked() {
                        choice = Some(true);
                    }
                    if replace && ui.button("Discard").clicked() {
                        choice = Some(false);
                    }
                    if ui.button("Cancel").clicked() {
                        choice = None;
                        return true;
                    }
                    false
                })
                .inner
            });
            drop(p);
            if let Some(save) = choice {
                self.proceed(intent, stamp, save && replace);
            } else if !modal.inner && !modal.should_close() {
                self.files.pending = Some((intent, stamp));
            }
        }
        if let Some(job) = self.files.loading.take() {
            let response = egui::Modal::new(egui::Id::new("importing")).show(ctx, |ui| {
                ui.set_width(340.);
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.heading("Opening file…");
                });
                ui.label(job.path.display().to_string());
                ui.button("Cancel").clicked()
            });
            if !response.inner && !response.should_close() {
                match job.result.try_recv() {
                    Err(TryRecvError::Empty) => {
                        self.files.loading = Some(job);
                        ctx.request_repaint_after(std::time::Duration::from_millis(40));
                        return;
                    }
                    Ok(Ok((rig, state))) => {
                        let mut p = self.project.write().unwrap();
                        if p.revision == job.revision {
                            p.load(rig, state, &job.path);
                            if job.pose_on_open {
                                self.files.pose_source = Some(p.source);
                                if p.clip_id.is_none() {
                                    let rev = p.revision;
                                    if let Err(e) = p.create_clip(rev, "Take 1".into(), 1.) {
                                        self.error = Some(e.to_string());
                                        return;
                                    }
                                }
                            }
                            self.notice = Some(format!(
                                "Opened {}  ·  {} {}",
                                job.path.file_name().unwrap_or_default().to_string_lossy(),
                                p.content.clips.len(),
                                if p.content.clips.len() == 1 {
                                    "clip"
                                } else {
                                    "clips"
                                }
                            ));
                            self.error = None;
                        } else {
                            self.error=Some("Project changed during import. Your edits were kept. Open the file again.".into());
                        }
                    }
                    Ok(Err(err)) => self.error = Some(format!("Open failed: {err:#}")),
                    Err(TryRecvError::Disconnected) => {
                        self.error = Some(
                            "Import stopped unexpectedly. The current project is unchanged.".into(),
                        )
                    }
                }
            }
            ctx.request_repaint();
        }
        if self.files.closing {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    pub(super) fn close_requested(&mut self, ctx: &egui::Context) {
        if !self.files.closing && ctx.input(|i| i.viewport().close_requested()) {
            self.files.choosing = false;
            self.request(Intent::Close);
            if !self.files.closing {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            }
        }
    }
}

impl Viewer {
    fn avatar_picker(&mut self, ctx: &egui::Context) {
        if !self.files.choosing {
            return;
        }
        let mut choice = None;
        let response = egui::Modal::new(egui::Id::new("new-avatar")).show(ctx, |ui| {
            ui.heading("Создать новую анимацию");
            ui.label("Выберите манекен или загрузите собственный риг.");
            ui.add_space(8.);
            ui.horizontal(|ui| {
                for r15 in [false, true] {
                    ui.vertical(|ui| {
                        ui.set_width(162.);
                        let (rect, response) =
                            ui.allocate_exact_size(Vec2::new(158., 182.), Sense::click());
                        let painter = ui.painter_at(rect);
                        painter.rect_filled(rect, 7., VIEWPORT);
                        let block = |x: f32, y: f32, w: f32, h: f32, c: Color32| {
                            let pos = pos2(rect.center().x + x, rect.min.y + y);
                            painter.rect_filled(
                                Rect::from_center_size(pos, Vec2::new(w, h)),
                                3.,
                                c,
                            );
                        };
                        let blue = Color32::from_rgb(49, 157, 181);
                        let navy = Color32::from_rgb(85, 105, 135);
                        block(0., 25., 34., 30., GOLD);
                        if r15 {
                            block(0., 62., 58., 39., blue);
                            block(0., 92., 55., 16., blue);
                        } else {
                            block(0., 71., 56., 57., blue);
                        }
                        for side in [-1., 1.] {
                            if r15 {
                                block(42. * side, 57., 21., 29., blue);
                                block(42. * side, 86., 21., 24., GOLD);
                                block(42. * side, 106., 18., 12., GOLD);
                                block(14. * side, 116., 26., 27., navy);
                                block(14. * side, 145., 25., 25., navy);
                                block(14. * side, 165., 26., 11., blue);
                            } else {
                                block(43. * side, 71., 24., 57., GOLD);
                                block(14. * side, 136., 26., 66., navy);
                            }
                        }
                        if ui
                            .add_sized(
                                [158., 32.],
                                primary(if r15 { "Roblox R15" } else { "Roblox R6" }),
                            )
                            .clicked()
                            || response.clicked()
                        {
                            choice = Some(r15);
                        }
                        ui.small(if r15 {
                            "15 частей · 4 цели IK"
                        } else {
                            "6 частей · цельные руки"
                        });
                    });
                }
            });
            ui.add_space(8.);
            ui.horizontal(|ui| {
                if ui.button("Открыть свой GLB…").clicked() {
                    self.files.choosing = false;
                    if let Some(path) = rfd::FileDialog::new()
                        .add_filter("GLB", &["glb"])
                        .pick_file()
                    {
                        self.request(Intent::Open(path, true));
                    }
                }
                if ui.button("Отмена").clicked() {
                    self.files.choosing = false;
                }
            });
        });
        if response.should_close() {
            self.files.choosing = false;
        }
        if let Some(kind) = choice {
            self.files.choosing = false;
            self.request(Intent::Avatar(kind));
            ctx.request_repaint();
        }
    }
}
pub(super) use crate::avatar::create_avatar;
