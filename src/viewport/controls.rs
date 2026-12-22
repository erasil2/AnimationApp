use super::*;
use egui::{Key, Modifiers};

fn shortcut(ctx: &egui::Context, enabled: bool, modifiers: Modifiers, key: Key) -> bool {
    enabled && ctx.input_mut(|i| i.consume_key(modifiers, key))
}

impl Viewer {
    pub(super) fn choose_file(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("Rig or project", &["glb", "animproj"])
            .pick_file()
        {
            self.open(&path);
        }
    }

    pub(super) fn welcome(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(VIEWPORT))
            .show(ctx, |ui| {
                ui.add_space((ui.available_height() * 0.44 - 112.).max(16.));
                ui.vertical_centered(|ui| {
                    let (rect, _) = ui.allocate_exact_size(Vec2::new(100., 58.), Sense::hover());
                    let painter = ui.painter_at(rect);
                    let points = [(9., 47.), (35., 15.), (66., 35.), (91., 8.)]
                        .map(|(x, y)| rect.min + Vec2::new(x, y));
                    for line in points.windows(2) {
                        painter.line_segment([line[0], line[1]], Stroke::new(3_f32, ACCENT));
                    }
                    for point in points {
                        painter.circle(point, 5., VIEWPORT, Stroke::new(3_f32, ACCENT));
                    }
                    ui.add_space(8.);
                    ui.heading(RichText::new("Start animating").size(27.).strong());
                    let hint =
                        "Drop a Blender rig (.glb) or an AnimationApp project (.animproj) here.";
                    ui.label(RichText::new(hint).color(MUTED));
                    ui.add_space(12.);
                    if ui
                        .add_sized([242., 39.], primary("Создать новую"))
                        .clicked()
                    {
                        self.files.choosing = true;
                    }
                    if ui
                        .add_sized([242., 34.], egui::Button::new("Open rig or project…"))
                        .on_hover_text("Ctrl+O")
                        .clicked()
                    {
                        self.choose_file();
                    }
                    if ui
                        .add_sized([242., 32.], egui::Button::new("Try the demo rig"))
                        .clicked()
                    {
                        match crate::import::load_bytes(
                            "Demo rig".into(),
                            include_bytes!("../../examples/demo-rig.glb").to_vec(),
                        ) {
                            Ok(rig) => {
                                let mut p = self.project.write().unwrap();
                                if p.rig.is_none() {
                                    p.load(rig, None, Path::new("demo-rig.glb"));
                                    self.error = None;
                                    self.notice =
                                        Some("Demo ready. Press Space to play Reach.".into());
                                }
                            }
                            Err(err) => self.error = Some(format!("{err:#}")),
                        }
                        ctx.request_repaint();
                    }
                    ui.add_space(8.);
                    ui.label(
                        RichText::new("In Blender, export the armature as glTF Binary (.glb).")
                            .color(MUTED),
                    );
                });
            });
    }

    pub(super) fn top(&mut self, ctx: &egui::Context, loaded: bool, shortcuts: bool) {
        let cmd = Modifiers::COMMAND;
        let mut open = shortcut(ctx, shortcuts, cmd, Key::O);
        let mut save_as = shortcut(ctx, shortcuts && loaded, cmd | Modifiers::SHIFT, Key::S);
        let mut save = shortcut(ctx, shortcuts && loaded, cmd, Key::S);
        let mut export = false;
        let mut redo = shortcut(ctx, shortcuts, cmd | Modifiers::SHIFT, Key::Z)
            || shortcut(ctx, shortcuts, cmd, Key::Y);
        let mut undo = shortcut(ctx, shortcuts, cmd, Key::Z);
        if shortcut(ctx, shortcuts && loaded, cmd, Key::F) {
            self.hierarchy = true;
            if self.compact {
                self.tools = false;
            }
            self.focus_search = true;
        }
        let mut fit = shortcut(ctx, shortcuts && loaded, Modifiers::NONE, Key::F);
        let mut apply = false;
        let shared = self.project.clone();
        let p = shared.read().unwrap();
        let draft = self.editor.draft_action(&p, self.selected);
        let editing = draft.is_some() && !self.figure.active();
        let revision = p.revision;
        egui::TopBottomPanel::top("toolbar").show(ctx, |ui| {
            ui.add_space(5.);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().button_padding.x = if self.compact { 6. } else { 10. };
                if !self.compact || !loaded {
                    let (rect, _) = ui.allocate_exact_size(Vec2::splat(24.), Sense::hover());
                    let center = rect.center();
                    for (a, b) in [((-8., 7.), (-2., -7.)), ((-2., -7.), (8., 4.))] {
                        let pts = [a, b].map(|(x, y)| center + Vec2::new(x, y));
                        ui.painter().line_segment(pts, Stroke::new(2.5_f32, ACCENT));
                        for at in pts {
                            ui.painter()
                                .circle(at, 2.4, SURFACE, Stroke::new(1.6_f32, ACCENT));
                        }
                    }
                    ui.label(RichText::new("AnimationApp").size(16.).strong().color(INK));
                    ui.separator();
                }
                if loaded {
                    open |= ui
                        .button("Open…")
                        .on_hover_text("Open GLB or project  ·  Ctrl+O")
                        .clicked();
                    save |= ui
                        .add(primary("Save"))
                        .on_hover_text("Save project  ·  Ctrl+S")
                        .clicked();
                    save_as |= ui
                        .button("Save as…")
                        .on_hover_text("Save a copy  ·  Ctrl+Shift+S")
                        .clicked();
                    if ui.selectable_label(self.graph.visible,"Графики").on_hover_text("Graph Editor · слои, кривые Безье и дуги IK").clicked(){
                        self.graph.visible = !self.graph.visible;
                    }
                    if ui.selectable_label(self.finish.visible,"Финал").on_hover_text("Камера, эффекты, оптимизация и подготовка к игре").clicked(){
                        self.finish.visible = !self.finish.visible;
                    }
                    if ui.selectable_label(self.production.visible,"Монтаж").on_hover_text("Клипы, комбо, перенос движения и библиотека поз").clicked(){
                        self.production.visible = !self.production.visible;
                    }
                    if ui.selectable_label(self.dynamics.visible,"Динамика").on_hover_text("Инерция, пружины, события и попадания").clicked(){
                        self.dynamics.visible = !self.dynamics.visible;
                    }
                    if ui.selectable_label(self.mechanics.visible,"Баланс").on_hover_text("Full Body IK, опоры и перенос веса").clicked(){
                        self.mechanics.visible = !self.mechanics.visible;
                    }
                    if ui.selectable_label(self.inspection.visible,"Проверка").on_hover_text("Диагностика, раскадровка, видео и версии").clicked(){
                        self.inspection.visible = !self.inspection.visible;
                    }
                    export = ui
                        .button("Export…")
                        .on_hover_text("Roblox Studio, Blender or Unreal Engine")
                        .clicked();
                    ui.separator();
                    undo |= ui
                        .add_enabled(!editing && p.can_undo(), egui::Button::new("Undo"))
                        .on_hover_text("Ctrl+Z")
                        .clicked();
                    redo |= ui
                        .add_enabled(!editing && p.can_redo(), egui::Button::new("Redo"))
                        .on_hover_text("Ctrl+Y or Ctrl+Shift+Z")
                        .clicked();
                    ui.separator();
                    if ui
                        .selectable_label(self.hierarchy, "Rig")
                        .on_hover_text("Joint hierarchy  ·  Ctrl+F")
                        .clicked()
                    {
                        self.hierarchy = !self.hierarchy;
                        if self.hierarchy && self.compact {
                            self.tools = false;
                        }
                    }
                    if ui
                        .selectable_label(self.tools, "Инструменты")
                        .on_hover_text("Ключи, IK, контроллеры, трейсеры и коллизии")
                        .clicked()
                    {
                        self.tools = !self.tools;
                        if self.tools && self.compact {
                            self.hierarchy = false;
                        }
                    }
                    ui.checkbox(&mut self.show_mesh, "Mesh");
                    fit |= ui.button("Fit view").on_hover_text("F").clicked();
                    ui.menu_button("Controls",|ui|{
                        ui.set_min_width(305.);
                        ui.strong("Working in the 3D view");
                        ui.label("В режиме «Экшн-фигурка» нажмите I для позы или K для съёмки с переходом вперёд.");
                        ui.separator();
                        egui::Grid::new("viewport-help").spacing([16.,6.]).show(ui,|ui|{
                            for (keys,description) in [
                                ("R","Rotate a bone or drag its tip"),
                                ("Ring","Rotate the selected joint"),
                                ("G","Move a joint in the view plane"),
                                ("Axis arrow","Move along X, Y or Z"),
                                ("Ctrl + drag","Snap to 15° or 0.1 m"),
                                ("Esc","Cancel a drag"),
                                ("I","Insert a pose key"),
                                ("B","Show or hide bones"),
                                ("Right drag","Orbit"),
                                ("Shift + drag","Pan"),
                                ("Wheel / F","Zoom at cursor / fit rig"),
                                ("Space","Play or pause"),
                                ("←  →","Previous or next key"),
                                ("Ctrl+Z","Undo"),
                            ]{ui.colored_label(ACCENT,keys);ui.label(description);ui.end_row();}
                        });
                        ui.separator();
                        ui.label("For IK, select a hand or foot, open Limb IK and add a chain. Drag the square target or the gold bend handle.");
                    });
                }
                if self.mcp.is_some() {
                    ui.colored_label(ACCENT, "MCP");
                }
            });
            if let Some(rig) = &p.rig {
                ui.horizontal(|ui| {
                    ui.set_min_height(24.);
                    if ui.add_enabled(!self.blocked()&&!self.figure.active(),primary("Создать новую")).clicked(){self.files.choosing=true;}
                    if ui.add_enabled(!self.figure.active() && !editing,egui::SelectableLabel::new(self.figure.enabled,"Экшн-фигурка")).on_hover_text("Stage full poses, record in real time and smooth transitions").clicked(){
                        self.figure.enabled = !self.figure.enabled;
                    }
                    if ui.add_enabled(!self.figure.active()&&!editing,egui::Button::new("Props…")).clicked(){self.figure.props.open=true;}
                    ui.separator();
                    let name = p
                        .path
                        .as_ref()
                        .and_then(|f| f.file_name())
                        .and_then(|f| f.to_str())
                        .unwrap_or(&rig.name);
                    if p.dirty {
                        ui.colored_label(Color32::from_rgb(255, 210, 120), "Unsaved");
                    }
                    if editing {
                        ui.colored_label(ACCENT, "Pose preview");
                        apply = ui
                            .small_button(if p.clip_id.is_some() {
                                "Set key"
                            } else {
                                "Apply"
                            })
                            .clicked();
                        if ui.small_button("Reset preview").clicked() {
                            self.editor.reset_preview();
                            self.error = None;
                        }
                        ui.label(RichText::new("Apply or reset before moving on").color(MUTED));
                    } else {
                        ui.add(egui::Label::new(RichText::new(name).strong()).truncate())
                            .on_hover_text(name);
                        if p.has_pose_overrides() {
                            ui.colored_label(ACCENT, "MCP preview excluded from save");
                        }
                        if self.export.running() {
                            ui.spinner();
                            ui.label("Exporting…");
                        } else if self.error.is_none()
                            && let Some(msg) = &self.notice
                        {
                            ui.separator();
                            ui.add(egui::Label::new(RichText::new(msg).color(MUTED)).truncate())
                                .on_hover_text(msg);
                        }
                    }
                });
            }
            if let Some(error) = self.error.clone() {
                ui.horizontal(|ui| {
                    if ui.small_button("Dismiss").clicked() {
                        self.error = None;
                    }
                    egui::ScrollArea::vertical().max_height(65.).show(ui, |ui| {
                        ui.colored_label(Color32::from_rgb(255, 166, 153), error);
                    });
                });
            }
            ui.add_space(5.);
        });
        if fit
            && let (Some(rig), Ok(pose)) = (
                &p.rig,
                p.preview_pose(p.clip_id, p.time, self.editor.preview(&p, self.selected)),
            )
        {
            self.camera.fit(rig, &pose, &p.content.props);
        }
        let history = !editing && ((undo && p.can_undo()) || (redo && p.can_redo()));
        drop(p);
        if self.blocked() {
            return;
        }
        if open {
            self.choose_file();
        } else if save || save_as {
            self.request(Intent::Save(save_as));
        } else if export {
            self.request(Intent::Export);
        } else if apply && let Some(action) = draft {
            self.apply(ctx, revision, action);
        } else if history && !self.figure.active() {
            let mut p = shared.write().unwrap();
            match p.history(revision, redo) {
                Ok(()) => {
                    self.error = None;
                    self.notice = Some(if redo { "Redone" } else { "Undone" }.into());
                }
                Err(e) => self.error = Some(format!("{e:#}")),
            }
        }
    }

    pub(super) fn timeline(&mut self, ctx: &egui::Context, shortcuts: bool) {
        let mut p = self.project.write().unwrap();
        self.review.update(ctx, &p, &self.figure);
        let mut focus = p.collision_focus;
        let mut clip = p.clip_id;
        let mut time = self.figure.cursor().unwrap_or(p.time);
        let mut playing = p.playing;
        let duration = p.duration();
        let mut times = if self.figure.enabled {
            self.figure.times(&p)
        } else {
            self.editor.key_times(&p, self.selected)
        };
        if let Some(g) = p.stack() {
            times.extend(g.times());
            times.sort_by(f32::total_cmp);
            times.dedup_by(|a, b| (*a - *b).abs() <= crate::keys::TIME_EPSILON);
        }
        if self.mechanics.visible {
            times.extend(p.body_times());
            times.sort_by(f32::total_cmp);
            times.dedup_by(|a, b| (*a - *b).abs() <= crate::keys::TIME_EPSILON);
        }
        let prev = times
            .iter()
            .rev()
            .copied()
            .find(|t| *t < time - crate::keys::TIME_EPSILON);
        let next = times
            .iter()
            .copied()
            .find(|t| *t > time + crate::keys::TIME_EPSILON);
        let enabled = !self.blocked()
            && !self.figure.frozen()
            && self.editor.draft_action(&p, self.selected).is_none();
        let keys = shortcuts && enabled;
        let mut toggle = shortcut(ctx, keys, Modifiers::NONE, Key::Space);
        let mut back = shortcut(ctx, keys, Modifiers::NONE, Key::ArrowLeft);
        let mut forward = shortcut(ctx, keys, Modifiers::NONE, Key::ArrowRight);
        egui::TopBottomPanel::bottom("timeline").show(ctx, |ui| {
            ui.add_space(6.);
            ui.add_enabled_ui(enabled, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if !self.compact {
                        ui.label(
                            RichText::new("TIMELINE")
                                .extra_letter_spacing(1.2)
                                .size(11.)
                                .color(MUTED),
                        );
                        ui.separator();
                    }
                    let label = clip.map_or("Rest pose", |id| p.content.clips[id].name.as_str());
                    egui::ComboBox::from_id_salt("clip")
                        .selected_text(label)
                        .width(142.)
                        .truncate()
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut clip, None, "Rest pose");
                            for (id, c) in p.content.clips.iter().enumerate() {
                                ui.selectable_value(&mut clip, Some(id), &c.name);
                            }
                        });
                    toggle |= ui
                        .add_enabled(
                            duration > 0.,
                            egui::Button::new(if playing { "Pause" } else { "Play" }),
                        )
                        .on_hover_text("Space")
                        .clicked();
                    back |= ui
                        .add_enabled(prev.is_some(), egui::Button::new("Prev key"))
                        .on_hover_text("Left arrow")
                        .clicked();
                    forward |= ui
                        .add_enabled(next.is_some(), egui::Button::new("Next key"))
                        .on_hover_text("Right arrow")
                        .clicked();
                    if clip.is_some() {
                        ui.add(
                            egui::DragValue::new(&mut time)
                                .speed(0.005)
                                .range(0.0..=duration)
                                .min_decimals(3)
                                .max_decimals(6)
                                .suffix(" s"),
                        );
                        ui.label(
                            RichText::new(format!(
                                "/ {duration:.3} s   ·   {} {}",
                                times.len(),
                                if times.len() == 1 { "key" } else { "keys" }
                            ))
                            .color(MUTED),
                        );
                    } else {
                        ui.label("Choose or create a clip to animate.");
                    }
                });
                if self.review.strip(ui, &p, &mut time, &mut focus) {
                    playing = false;
                }
                if duration > 0. {
                    dynamics::strip(ui, &p, &mut time);
                    scrubber(
                        ui,
                        &mut time,
                        duration,
                        &times,
                        self.figure.enabled.then(|| self.figure.range(&p)),
                    );
                }
            });
            ui.add_space(4.);
        });
        if !enabled {
            p.playing = false;
            return;
        }
        if clip != p.clip_id && self.figure.smoothing() {
            return;
        }
        if clip != p.clip_id {
            let _ = p.set_view(clip, 0.);
            return;
        }
        if back && let Some(t) = prev {
            time = t;
        }
        if forward && let Some(t) = next {
            time = t;
        }
        if time != p.time {
            playing = false;
        }
        if toggle && duration > 0. {
            playing = !playing;
            if playing && time >= duration {
                time = 0.;
            }
        }
        p.collision_focus = focus.filter(|e| (time - e.time_seconds).abs() < 1e-6 && !playing);
        p.time = time;
        p.playing = playing;
    }
}

fn scrubber(
    ui: &mut egui::Ui,
    time: &mut f32,
    duration: f32,
    times: &[f32],
    range: Option<(f32, f32)>,
) {
    let (response, painter) = ui.allocate_painter(
        Vec2::new(ui.available_width(), 45.),
        Sense::click_and_drag(),
    );
    let rect = response.rect.shrink2(Vec2::new(7., 0.));
    let x = |t: f32| rect.left() + rect.width() * (t / duration);
    let y = rect.bottom() - 12.;
    painter.rect_filled(response.rect, 4., VIEWPORT);
    if let Some((a, b)) = range {
        let color = Color32::from_rgba_unmultiplied(60, 198, 174, 28);
        painter.rect_filled(
            Rect::from_min_max(pos2(x(a), rect.top()), pos2(x(b), rect.bottom())),
            0.,
            color,
        );
        for at in [a, b] {
            painter.line_segment(
                [pos2(x(at), rect.top()), pos2(x(at), rect.bottom())],
                Stroke::new(1_f32, ACCENT),
            );
        }
    }
    let step = (duration * 1000. / (rect.width() / 84.).max(1.)).max(1.);
    let base = 10_f32.powf(step.log10().floor());
    let major = [1., 2., 5., 10.]
        .into_iter()
        .map(|n| n * base)
        .find(|&v| v >= step)
        .unwrap_or(step)
        / 1000.;
    for i in 0..=((duration / major * 5.).floor() as i32).min(500) {
        let t = i as f32 * major / 5.;
        let px = x(t);
        let h = if i % 5 == 0 { 11. } else { 5. };
        painter.line_segment(
            [pos2(px, y - 6.), pos2(px, y - 6. - h)],
            Stroke::new(1_f32, LINE),
        );
        if i % 5 == 0 && px + 46. < rect.right() {
            painter.text(
                pos2(px, rect.top() + 3.),
                egui::Align2::LEFT_TOP,
                if major < 0.01 {
                    format!("{t:.4} s")
                } else if major < 0.1 {
                    format!("{t:.3} s")
                } else {
                    format!("{t:.2} s")
                },
                egui::FontId::monospace(10.),
                MUTED,
            );
        }
    }
    if (response.clicked() || response.dragged())
        && let Some(pos) = response.interact_pointer_pos()
    {
        let t = ((pos.x - rect.left()) / rect.width()).clamp(0., 1.) * duration;
        let idx = times.partition_point(|v| *v < t);
        *time = times
            .get(idx.saturating_sub(1)..(idx + 1).min(times.len()))
            .unwrap_or_default()
            .iter()
            .copied()
            .min_by(|a, b| (*a - t).abs().total_cmp(&(*b - t).abs()))
            .filter(|key| (x(*key) - pos.x).abs() <= 5.)
            .unwrap_or(t);
    }
    painter.line_segment(
        [pos2(rect.left(), y), pos2(rect.right(), y)],
        Stroke::new(4_f32, Color32::from_rgb(55, 71, 93)),
    );
    painter.line_segment(
        [pos2(rect.left(), y), pos2(x(*time), y)],
        Stroke::new(3_f32, ACCENT),
    );
    let mut last = f32::NEG_INFINITY;
    for &key in times {
        let px = x(key);
        if px - last >= 2. {
            let center = pos2(px, y);
            let points = vec![
                center - Vec2::Y * 6.,
                center + Vec2::X * 5.,
                center + Vec2::Y * 6.,
                center - Vec2::X * 5.,
            ];
            painter.add(egui::Shape::convex_polygon(
                points,
                GOLD,
                Stroke::new(1_f32, VIEWPORT),
            ));
            last = px;
        }
    }
    let head = pos2(x(*time), rect.top());
    painter.line_segment(
        [head, pos2(head.x, rect.bottom())],
        Stroke::new(1.8_f32, ACCENT),
    );
    painter.add(egui::Shape::convex_polygon(
        vec![
            head - Vec2::X * 6.,
            head + Vec2::X * 6.,
            head + Vec2::Y * 9.,
        ],
        ACCENT,
        Stroke::NONE,
    ));
    response.on_hover_text("Drag to scrub. Click near a marker to snap to its exact key time.");
}
