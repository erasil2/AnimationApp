use super::capture::{Frame, Take};
use super::*;
use crate::motion::{Curve, Span};
use anyhow::{Context, Result, ensure};

pub(super) struct Stage {
    pub revision: u64,
    pub draft: Project,
    take: Option<Take>,
    pub smoothing: bool,
}
impl Stage {
    fn new(project: &Project) -> Self {
        Self {
            revision: project.revision,
            draft: project.scratch(),
            take: None,
            smoothing: false,
        }
    }
}

pub(super) struct Figure {
    pub enabled: bool,
    pub stage: Option<Stage>,
    pub(super) fps: u32,
    filter: u32,
    playback: Option<(Vec<f32>, f32)>,
    clip: Option<(u64, usize)>,
    from: u32,
    pub(super) to: u32,
    pub looping: bool,
    pub ghosts: bool,
    curve: Curve,
    copied: Option<Frame>,
    pub props: super::assets::Assets,
}
impl Default for Figure {
    fn default() -> Self {
        Self {
            enabled: false,
            stage: None,
            fps: 30,
            filter: 0,
            playback: None,
            clip: None,
            from: 0,
            to: 30,
            looping: false,
            ghosts: false,
            curve: Curve::Ease,
            copied: None,
            props: Default::default(),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Command {
    Store,
    Shoot,
    Frames,
    Denoise,
    Copy,
    Paste(bool),
    Record,
    Finish,
    Cancel,
    Preview,
    Apply,
    Play,
    New,
}

impl Figure {
    pub(super) fn advance_frames(&mut self, p: &mut Project, dt: f32) -> bool {
        if !self.enabled || !p.playing || self.active() {
            self.playback = None;
            return false;
        }
        let Some((frames, index)) = &mut self.playback else {
            return false;
        };
        *index = (*index + dt * self.fps as f32) % (frames.len() as f32);
        p.time = frames[*index as usize].min(p.duration());
        true
    }
    pub(super) fn stop_frames(&mut self) {
        self.playback = None;
    }
    pub fn cursor(&self) -> Option<f32> {
        self.stage.as_ref()?.take.as_ref().map(Take::cursor)
    }
    pub fn recording(&self) -> bool {
        self.stage.as_ref().is_some_and(|s| s.take.is_some())
    }
    pub fn active(&self) -> bool {
        self.stage.is_some()
    }
    pub fn smoothing(&self) -> bool {
        self.stage.as_ref().is_some_and(|s| s.smoothing)
    }
    pub fn frozen(&self) -> bool {
        self.active() && !self.smoothing()
    }
    pub fn range(&self, p: &Project) -> (f32, f32) {
        let fps = self.fps as f32;
        (
            (self.from as f32 / fps).min(p.duration()),
            (self.to as f32 / fps).min(p.duration()),
        )
    }
    pub fn times(&self, p: &Project) -> Vec<f32> {
        let mut times = Vec::new();
        if let Some(id) = p.clip_id {
            for track in &p.content.clips[id].tracks {
                times.extend_from_slice(&track.times);
            }
            for c in &p.content.chains {
                if let Some(keys) = c.keys.get(&id) {
                    times.extend(keys.iter().map(|k| k.time_seconds));
                }
            }
            for c in &p.content.appendages {
                if let Some(keys) = c.keys.get(&id) {
                    times.extend(keys.iter().map(|k| k.time_seconds));
                }
            }
            times.sort_unstable_by(f32::total_cmp);
            times.dedup_by(|a, b| (*a - *b).abs() <= crate::keys::TIME_EPSILON);
        }
        times
    }

    pub fn stage_action(&mut self, p: &Project, action: Action) -> Result<()> {
        let work = self.stage.get_or_insert_with(|| Stage::new(p));
        ensure!(
            !work.smoothing,
            "Apply or cancel the transition preview first"
        );
        p.check_revision(work.revision)?;
        let rev = work.draft.revision;
        action.apply(&mut work.draft, rev)?;
        Ok(())
    }

    pub fn capture(
        &mut self,
        p: &mut Project,
        editor: &Editor,
        selected: Option<usize>,
        now: f64,
    ) -> Result<bool> {
        let Some(s) = &mut self.stage else {
            return Ok(false);
        };
        let Some(take) = &mut s.take else {
            return Ok(false);
        };
        if take.clock.is_none()
            && editor.draft_action(&s.draft, selected).is_none()
            && s.draft.revision == s.revision + 1
        {
            return Ok(false);
        }
        let pose = Frame::read(&s.draft, editor.preview(&s.draft, selected))?;
        if !take.sample(now, pose) {
            return Ok(false);
        }
        p.check_revision(s.revision)?;
        take.finish_filtered(p, self.filter)?;
        self.stage = None;
        self.looping = true;
        p.playing = true;
        Ok(true)
    }

    pub(super) fn command(
        &mut self,
        p: &mut Project,
        editor: &Editor,
        selected: Option<usize>,
        command: Command,
    ) -> Result<&'static str> {
        if matches!(command, Command::Cancel) {
            self.stage = None;
            p.playing = false;
            return Ok("Preview discarded");
        }
        if let Some(s) = &self.stage {
            p.check_revision(s.revision)?;
        }
        ensure!(!p.has_pose_overrides(), "Clear the MCP pose preview first");
        if matches!(command, Command::New) {
            p.create_clip(
                p.revision,
                format!("Take {}", p.content.clips.len() + 1),
                30. / self.fps as f32,
            )?;
            return Ok("Created a 30-frame clip");
        }
        let id = p.clip_id.context("Select a clip")?;
        let (from, to) = self.range(p);
        let source = self.stage.as_ref().map_or(&*p, |s| &s.draft);
        let preview = editor.preview(source, selected);
        match command {
            Command::Shoot => {
                let fps = self.fps as f32;
                let next = ((p.time * fps).round() + 1.) / fps;
                let end = p.duration();
                Frame::read(source, preview)?.write_pose(p, Some(next))?;
                self.stage = None;
                p.time = next.min(p.duration());
                if p.duration() > end {
                    self.to = (p.duration() * self.fps as f32).round() as u32;
                }
                Ok("Кадр снят. Можно менять следующую позу.")
            }
            Command::Frames => {
                let frames: Vec<_> = self
                    .times(p)
                    .into_iter()
                    .filter(|&t| t >= from - 1e-5 && t <= to + 1e-5)
                    .collect();
                ensure!(!frames.is_empty(), "В диапазоне нет снятых поз");
                p.time = frames[0];
                self.playback = Some((frames, 0.));
                p.playing = true;
                Ok("Покадровый повтор · Пробел для остановки")
            }
            Command::Denoise => {
                let mut s = Stage::new(p);
                Take::denoise(&mut s.draft, from, to, self.fps as f32, self.filter)?;
                s.smoothing = true;
                self.stage = Some(s);
                p.time = from;
                p.playing = true;
                Ok("Предпросмотр фильтра. Apply — применить, Discard — отменить.")
            }
            Command::Store => {
                Frame::read(source, preview)?.store(p)?;
                self.stage = None;
                Ok("Full pose stored")
            }
            Command::Copy => {
                self.copied = Some(Frame::read(source, preview)?);
                Ok("Pose copied")
            }
            Command::Paste(mirror) => {
                let data = self.copied.as_ref().context("Copy a pose first")?;
                let mut stage = Stage::new(p);
                if mirror {
                    data.mirror(p)?.store(&mut stage.draft)?;
                } else {
                    data.store(&mut stage.draft)?;
                }
                self.stage = Some(stage);
                p.playing = false;
                Ok("Previewing pose. Store it or discard.")
            }
            Command::Record => {
                let mut s = Stage::new(p);
                s.draft.time = from;
                s.take = Some(Take::arm(&s.draft, from, to, self.fps as f32)?);
                p.set_view(Some(id), from)?;
                self.stage = Some(s);
                Ok("Armed. Drag a bone or controller to begin.")
            }
            Command::Finish => {
                self.stage
                    .as_mut()
                    .and_then(|s| s.take.as_mut())
                    .context("No recording")?
                    .finish_filtered(p, self.filter)?;
                self.stage = None;
                self.looping = true;
                p.playing = true;
                Ok("Recorded. Playing the range.")
            }
            Command::Preview => {
                let mut s = Stage::new(p);
                s.draft.content.transition(Span {
                    clip: id,
                    from,
                    to,
                    curve: self.curve,
                })?;
                s.smoothing = true;
                s.draft.time = from;
                self.stage = Some(s);
                p.time = from;
                p.playing = true;
                Ok("Preview only. Apply or cancel.")
            }
            Command::Apply => {
                let s = self
                    .stage
                    .as_ref()
                    .context("Preview the transition first")?;
                ensure!(s.smoothing, "Invalid transition preview");
                p.commit(s.draft.content.clone());
                self.stage = None;
                Ok("Transition applied. Ctrl+Z to undo.")
            }
            Command::Play => {
                ensure!(to > from, "Choose a nonempty range");
                p.time = from;
                p.playing = true;
                self.looping = true;
                Ok("Looping selected range")
            }
            _ => unreachable!(),
        }
    }
}

impl Viewer {
    pub(super) fn figure_panel(&mut self, ctx: &egui::Context, shortcuts: bool) {
        if !self.figure.enabled {
            return;
        }
        let shared = self.project.clone();
        let mut p = shared.write().unwrap();
        let f = &mut self.figure;
        let clip = p.clip_id.map(|id| (p.source, id));
        if f.clip != clip {
            f.clip = clip;
            f.from = 0;
            f.to = (p.duration() * f.fps as f32).ceil() as u32;
            f.stage = None;
            f.playback = None;
            f.looping = false;
        }
        let mut cmd = None;
        let fps = f.fps as f32;
        let max = (p.duration() * fps).ceil() as u32;
        f.from = f.from.min(max);
        f.to = f.to.min(max).max(f.from);
        let current = f.stage.as_ref().map_or(&*p, |s| &s.draft);
        let editing = self.editor.draft_action(current, self.selected).is_some();
        let waiting = f.active() || editing;
        let recording = f
            .stage
            .as_ref()
            .and_then(|s| s.take.as_ref())
            .map(|t| (t.clock.is_some(), t.cursor()));
        let mut frame = recording.map_or(p.time, |t| t.1) * fps;
        let old = frame;
        let strip = |ui: &mut egui::Ui| {
            ui.add_space(4.);
            ui.spacing_mut().button_padding.x = 7.;
            let actions = |ui: &mut egui::Ui| {
                if recording.is_none() && !f.smoothing() {
                    if ui
                        .add_enabled(clip.is_some() && !p.playing, primary("Снять кадр"))
                        .on_hover_text("K · Сохранить всю позу и перейти к следующему кадру")
                        .clicked()
                    {
                        cmd = Some(Command::Shoot);
                    }
                    if !waiting
                        && clip.is_some()
                        && ui
                            .button("▶ Кадры")
                            .on_hover_text("Повторить снятые позы в диапазоне с выбранной частотой")
                            .clicked()
                    {
                        cmd = Some(Command::Frames);
                    }
                }
                if let Some(take) = recording {
                    ui.colored_label(GOLD, if take.0 { "Recording" } else { "Drag to start" });
                    ui.label(format!("Frame {frame} / {}", f.to));
                    if ui
                        .add_enabled(take.0, egui::Button::new("Stop & play"))
                        .clicked()
                    {
                        cmd = Some(Command::Finish);
                    }
                } else if f.smoothing() {
                    ui.label("Transition preview");
                    if ui
                        .add_enabled(self.review.ready(), primary("Apply"))
                        .on_disabled_hover_text("Дождитесь проверки коллизий")
                        .clicked()
                    {
                        cmd = Some(Command::Apply);
                    }
                } else {
                    if ui
                        .add_enabled(clip.is_some() && !p.playing, primary("Store pose"))
                        .on_hover_text("I   Store all joints and controller inputs together")
                        .clicked()
                    {
                        cmd = Some(Command::Store);
                    }
                    if ui
                        .add_enabled(clip.is_some(), egui::Button::new("Copy"))
                        .clicked()
                    {
                        cmd = Some(Command::Copy);
                    }
                    if !waiting {
                        if ui
                            .add_enabled(
                                f.copied.is_some() && clip.is_some(),
                                egui::Button::new("Paste"),
                            )
                            .clicked()
                        {
                            cmd = Some(Command::Paste(false));
                        }
                        if ui
                            .add_enabled(
                                f.copied.is_some() && clip.is_some(),
                                egui::Button::new("Mirror"),
                            )
                            .on_hover_text(
                                "Reflect the copied pose across X = 0. Pairs .L/.R or _L/_R.",
                            )
                            .clicked()
                        {
                            cmd = Some(Command::Paste(true));
                        }
                        if ui.add_enabled(clip.is_some()&&f.to>f.from,egui::Button::new(RichText::new("Record range").color(AXES[0]))).on_hover_text("Replace the selected range on all joints. Drag to start. One undo restores the original.").clicked(){cmd=Some(Command::Record);}
                        if ui
                            .button("+ 30 frames")
                            .on_hover_text("Create a separate empty clip")
                            .clicked()
                        {
                            cmd = Some(Command::New);
                        }
                    } else {
                        ui.colored_label(GOLD, "Unstored pose");
                    }
                }
                if waiting && ui.button("Discard").clicked() {
                    cmd = Some(Command::Cancel);
                }
                if !waiting && clip.is_some() {
                    ui.separator();
                    egui::ComboBox::from_id_salt("curve")
                        .width(90.)
                        .selected_text(match f.curve {
                            Curve::Ease => "Smooth",
                            Curve::Hold => "Hold",
                            Curve::Original => "Original",
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut f.curve, Curve::Ease, "Smooth");
                            ui.selectable_value(&mut f.curve, Curve::Hold, "Hold");
                            ui.selectable_value(&mut f.curve, Curve::Original, "Original");
                        });
                    if ui.button("Preview range").clicked() {
                        cmd = Some(Command::Preview);
                    }
                }
            };
            ui.horizontal_wrapped(actions);
            if clip.is_some() {
                ui.horizontal_wrapped(|ui| {
                    ui.add_enabled(
                        !waiting || f.smoothing(),
                        egui::DragValue::new(&mut frame)
                            .range(0.0..=max as f32)
                            .speed(1.0)
                            .max_decimals(3)
                            .update_while_editing(false)
                            .clamp_existing_to_range(false)
                            .prefix("Frame "),
                    );
                    ui.add_enabled_ui(!waiting, |ui| {
                        ui.add(
                            egui::DragValue::new(&mut f.from)
                                .range(0..=max)
                                .prefix("In "),
                        );
                        ui.add(
                            egui::DragValue::new(&mut f.to)
                                .range(f.from..=max)
                                .prefix("Out "),
                        );
                        if ui.button("Whole clip").clicked() {
                            f.from = 0;
                            f.to = max;
                        }
                        egui::ComboBox::from_id_salt("fps")
                            .width(74.)
                            .selected_text(format!("{} fps", f.fps))
                            .show_ui(ui, |ui| {
                                for rate in [6, 8, 12, 15, 24, 25, 30, 48, 50, 60, 120] {
                                    if ui
                                        .selectable_value(&mut f.fps, rate, format!("{rate} fps"))
                                        .changed()
                                    {
                                        f.from = (f.from as f32 * rate as f32 / fps).round() as u32;
                                        f.to = (f.to as f32 * rate as f32 / fps)
                                            .round()
                                            .min((p.duration() * rate as f32).ceil())
                                            as u32;
                                    }
                                }
                            });
                        if ui.button("Play range").clicked() {
                            cmd = Some(Command::Play);
                        }
                        ui.checkbox(&mut f.looping, "Loop range");
                        egui::ComboBox::from_id_salt("filter").selected_text(match f.filter{0=>"Фильтр выкл.",1=>"Лёгкий",3=>"Средний",_=>"Сильный"}).show_ui(ui,|ui|{
                            for (n,label) in [(0,"Фильтр выкл."),(1,"Лёгкий"),(3,"Средний"),(6,"Сильный")]{ui.selectable_value(&mut f.filter,n,label);}
                        }).response.on_hover_text("Убирает дрожание при завершении записи. Крайние позы сохраняются.");
                        if f.filter>0 && ui.button("Убрать дрожание").on_hover_text("Предпросмотр фильтра для выделенного диапазона. Заменит ключи покадровыми отсчётами.").clicked(){cmd=Some(Command::Denoise);}
                    });
                    ui.checkbox(&mut f.ghosts, "Ghosts")
                        .on_hover_text("Show the previous and next keyed poses");
                });
            } else {
                ui.label("Select a clip or create a new take to pose the rig.");
            }
            ui.add_space(4.);
        };
        egui::TopBottomPanel::top("figure-strip").show(ctx, strip);
        if frame != old {
            p.time = (frame / fps).min(p.duration());
            p.playing = false;
        }
        if shortcuts
            && !p.playing
            && !f.smoothing()
            && recording.is_none()
            && !self.rig_tools.dragging()
            && !self.editor.dragging()
            && clip.is_some()
            && ctx.input(|i| i.modifiers.is_none())
        {
            if ctx.input(|i| i.key_pressed(egui::Key::K)) {
                cmd = Some(Command::Shoot);
            } else if ctx.input(|i| i.key_pressed(egui::Key::I)) {
                cmd = Some(Command::Store);
            }
        }
        if let Some(command) = cmd {
            f.playback = None;
            p.collision_focus = None;
            match f.command(&mut p, &self.editor, self.selected, command) {
                Ok(msg) => {
                    if !matches!(command, Command::Copy) {
                        self.editor.reset_preview();
                        self.rig_tools.cancel_drag();
                    }
                    self.notice = Some(msg.into());
                    self.error = None;
                }
                Err(err) => self.error = Some(format!("{err:#}")),
            }
            ctx.request_repaint();
        }
        p.mark_window_preview(f.active() || self.editor.draft_action(&p, self.selected).is_some());
    }
}
