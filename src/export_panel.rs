use std::{
    collections::BTreeSet,
    path::PathBuf,
    sync::mpsc::{self, Receiver, TryRecvError},
};

use eframe::egui::{self, Color32, Context, RichText};

use crate::{
    core::{ExportSnapshot, SharedProject},
    export::{self, Plan, Profile, Report, Request},
};

pub struct ExportPanel {
    open: bool,
    source: u64,
    profile: Profile,
    clips: BTreeSet<usize>,
    frames_per_second: u32,
    folder: Option<PathBuf>,
    name: String,
    blender: Option<PathBuf>,
    preview: Option<Plan>,
    error: Option<String>,
    report: Option<Report>,
    running: Option<Receiver<anyhow::Result<Report>>>,
}

impl Default for ExportPanel {
    fn default() -> Self {
        Self {
            open: false,
            source: 0,
            profile: Profile::default(),
            clips: BTreeSet::new(),
            frames_per_second: 30,
            folder: None,
            name: String::new(),
            blender: None,
            preview: None,
            error: None,
            report: None,
            running: None,
        }
    }
}

impl ExportPanel {
    pub fn running(&self) -> bool {
        self.running.is_some()
    }
    pub fn visible(&self) -> bool {
        self.open
    }

    pub fn open(&mut self) {
        self.open = true;
    }

    pub fn needs_project(&self) -> bool {
        self.open || self.running.is_some()
    }

    pub fn show(&mut self, ctx: &Context, shared: &SharedProject, editing: bool) {
        self.poll();
        if !self.open {
            return;
        }
        let (source, clip_id, snapshot) = {
            let project = shared.read().unwrap();
            (project.source, project.clip_id, project.export_snapshot())
        };
        let Ok(snapshot) = snapshot else { return };
        if self.source != source {
            self.source = source;
            self.error = None;
            self.report = None;
            self.clips = clip_id.into_iter().collect();
            if self.clips.is_empty() && !snapshot.content.clips.is_empty() {
                self.clips.insert(0);
            }
            self.preview = None;
        }
        self.clips.retain(|id| *id < snapshot.content.clips.len());
        if self
            .preview
            .as_ref()
            .is_some_and(|plan| plan.revision != snapshot.revision)
        {
            self.preview = None;
        }
        let mut open = self.open;
        egui::Window::new("Export animation")
            .id(egui::Id::new("animation-export"))
            .open(&mut open)
            .default_width(470.0)
            .vscroll(true)
            .max_height((ctx.screen_rect().height() - 85.).max(185.))
            .show(ctx, |ui| {
                let running = self.running.is_some();
                if editing && !running {
                    ui.colored_label(
                        Color32::from_rgb(255, 210, 120),
                        "Apply or reset the pose preview before exporting.",
                    );
                }
                ui.add_enabled_ui(!running && !editing, |ui| {
                    let mut changed = false;
                    egui::ComboBox::from_id_salt("export-profile")
                        .selected_text(self.profile.label())
                        .show_ui(ui, |ui| {
                            for profile in Profile::ALL {
                                changed |= ui
                                    .selectable_value(&mut self.profile, profile, profile.label())
                                    .changed();
                            }
                        });
                    changed |= ui
                        .add(
                            egui::DragValue::new(&mut self.frames_per_second)
                                .range(1..=240)
                                .speed(1.0)
                                .prefix("Bake FPS "),
                        )
                        .changed();
                    ui.separator();
                    ui.horizontal_wrapped(|ui| {
                        ui.strong(format!("Clips ({})", self.clips.len()));
                        if let Some(id) = clip_id
                            && ui.small_button("Current only").clicked()
                        {
                            self.clips = BTreeSet::from([id]);
                            changed = true;
                        }
                        if ui.small_button("Clear clips").clicked() {
                            self.clips.clear();
                            changed = true;
                        }
                        if ui.small_button("Select all").clicked() {
                            self.clips = (0..snapshot.content.clips.len()).collect();
                            changed = true;
                        }
                    });
                    egui::ScrollArea::vertical()
                        .id_salt("export-clips")
                        .max_height(135.0)
                        .show(ui, |ui| {
                            for (id, clip) in snapshot.content.clips.iter().enumerate() {
                                let mut selected = self.clips.contains(&id);
                                if ui
                                    .checkbox(
                                        &mut selected,
                                        format!("{} · {:.3} s", clip.name, clip.duration),
                                    )
                                    .changed()
                                {
                                    if selected {
                                        self.clips.insert(id);
                                    } else {
                                        self.clips.remove(&id);
                                    }
                                    changed = true;
                                }
                            }
                        });
                    if snapshot.content.clips.is_empty() {
                        ui.label("Add a clip before exporting.");
                    }
                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.button("Choose output folder…").clicked()
                            && let Some(path) = rfd::FileDialog::new().pick_folder()
                        {
                            self.folder = Some(path);
                            changed = true;
                        }
                        if let Some(path) = &self.folder {
                            ui.label(path.display().to_string());
                        }
                    });
                    changed |= ui
                        .add(
                            egui::TextEdit::singleline(&mut self.name)
                                .hint_text("Bundle name (automatic if blank)"),
                        )
                        .changed();
                    if self.profile.needs_blender() {
                        ui.horizontal(|ui| {
                            if ui.button("Locate Blender…").clicked()
                                && let Some(path) = rfd::FileDialog::new().pick_file()
                            {
                                self.blender = Some(path);
                                changed = true;
                            }
                            ui.label(self.blender.as_ref().map_or_else(
                                || "Auto-detect Blender".into(),
                                |path| path.display().to_string(),
                            ));
                            if self.blender.is_some() && ui.small_button("Reset").clicked() {
                                self.blender = None;
                                changed = true;
                            }
                        });
                    }
                    if changed {
                        self.report = None;
                        self.preview = None;
                        self.error = None;
                    }
                    ui.horizontal_wrapped(|ui| {
                        let hint = if self.clips.is_empty() {
                            "Select at least one clip."
                        } else if self.folder.is_none() {
                            "Choose an output folder."
                        } else if self.preview.is_none() {
                            "Preview files to enable export."
                        } else {
                            ""
                        };
                        if ui
                            .add_enabled(
                                !self.clips.is_empty() && self.folder.is_some(),
                                egui::Button::new("Preview files"),
                            )
                            .clicked()
                        {
                            match self
                                .request()
                                .and_then(|request| export::plan(&snapshot, &request))
                            {
                                Ok(plan) => {
                                    self.preview = Some(plan);
                                    self.error = None;
                                    self.report = None;
                                }
                                Err(error) => {
                                    self.preview = None;
                                    self.error = Some(format!("{error:#}"));
                                }
                            }
                        }
                        let ready = self
                            .preview
                            .as_ref()
                            .is_some_and(|plan| plan.issues.is_empty());
                        if ui.add_enabled(ready, egui::Button::new("Export")).clicked() {
                            match self.request() {
                                Ok(request) => self.start(ctx, snapshot.clone(), request),
                                Err(error) => self.error = Some(format!("{error:#}")),
                            }
                        }
                        if !ready && !running && self.report.is_none() {
                            ui.label(hint);
                        }
                    });
                    if let Some(plan) = &self.preview {
                        ui.separator();
                        ui.label(plan.bundle.display().to_string());
                        for file in &plan.files {
                            ui.monospace(file);
                        }
                        for issue in &plan.issues {
                            ui.colored_label(Color32::from_rgb(255, 166, 153), issue);
                        }
                        for warning in &plan.warnings {
                            ui.label(warning);
                        }
                    }
                });
                if running {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Baking and writing animation…");
                    });
                }
                if let Some(error) = &self.error {
                    ui.colored_label(Color32::from_rgb(255, 166, 153), error);
                }
                if let Some(report) = &self.report {
                    ui.separator();
                    ui.label(RichText::new("Export complete").strong());
                    if report.plan.revision != snapshot.revision {
                        ui.label(
                            "This export predates the latest edits. Preview again to include them.",
                        );
                    }
                    ui.label(report.plan.bundle.display().to_string());
                    ui.label(report.plan.import_instructions);
                }
            });
        self.open = open;
    }

    fn request(&self) -> anyhow::Result<Request> {
        Ok(Request {
            profile: self.profile,
            clip_ids: self.clips.iter().copied().collect(),
            frames_per_second: self.frames_per_second,
            output_directory: self
                .folder
                .clone()
                .ok_or_else(|| anyhow::anyhow!("Choose an output folder"))?,
            bundle_name: (!self.name.trim().is_empty()).then(|| self.name.trim().to_owned()),
            blender_path: self.blender.clone(),
        })
    }

    fn start(&mut self, ctx: &Context, snapshot: ExportSnapshot, request: Request) {
        let (send, receive) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = send.send(export::run(&snapshot, &request));
            ctx.request_repaint();
        });
        self.running = Some(receive);
        self.report = None;
        self.error = None;
    }

    fn poll(&mut self) {
        let Some(receiver) = &self.running else {
            return;
        };
        match receiver.try_recv() {
            Ok(Ok(report)) => {
                self.report = Some(report);
                self.error = None;
            }
            Ok(Err(error)) => self.error = Some(format!("{error:#}")),
            Err(TryRecvError::Disconnected) => {
                self.error = Some("Export worker exited unexpectedly.".into())
            }
            Err(TryRecvError::Empty) => return,
        }
        self.preview = None;
        self.open = true;
        self.running = None;
    }
}
