use std::{
    f32::consts::TAU,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use eframe::egui::{self, Color32, Pos2, Rect, RichText, Sense, Stroke, Vec2, pos2};
use glam::Vec3;

use crate::{
    core::{Pose, Project, Rig, SharedProject},
    edit_panel::{Action, CreatedControl, Editor, near_handle},
    export_panel::ExportPanel,
    project_file,
    tracer::{Series as TraceSeries, Settings as TraceSettings, Space},
};

pub(crate) mod agent;
mod assets;
use crate::capture;
mod controls;
mod dynamics;
mod figure;
mod finish;
mod graph_editor;
mod inspection_panel;
mod mechanics;
mod production;
mod review;
mod rig_tools;
use rig_tools::RigTools;
#[cfg(test)]
mod tests;
mod workflow;
use workflow::{Intent, Workflow};

pub(crate) fn primary(label: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(label).strong().color(VIEWPORT)).fill(ACCENT)
}
const INK: Color32 = Color32::from_rgb(223, 230, 242);
pub(crate) const MUTED: Color32 = Color32::from_rgb(152, 169, 192);
pub(crate) const ACCENT: Color32 = Color32::from_rgb(91, 222, 204);
pub(crate) const GOLD: Color32 = Color32::from_rgb(255, 194, 100);
const SURFACE: Color32 = Color32::from_rgb(28, 34, 45);
const VIEWPORT: Color32 = Color32::from_rgb(15, 20, 29);
const LINE: Color32 = Color32::from_rgb(51, 62, 78);
pub(crate) const AXES: [Color32; 3] = [
    Color32::from_rgb(250, 104, 124),
    Color32::from_rgb(136, 219, 118),
    Color32::from_rgb(101, 166, 255),
];

fn configure_style(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    let mut style = (*ctx.style()).clone();
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = SURFACE;
    visuals.window_fill = SURFACE;
    visuals.extreme_bg_color = VIEWPORT;
    visuals.faint_bg_color = Color32::from_rgb(35, 43, 56);
    visuals.selection.bg_fill = Color32::from_rgb(32, 79, 85);
    visuals.selection.stroke = Stroke::new(1_f32, ACCENT);
    for (item, fill, fg) in [
        (&mut visuals.widgets.noninteractive, SURFACE, INK),
        (
            &mut visuals.widgets.inactive,
            Color32::from_rgb(42, 51, 66),
            INK,
        ),
        (
            &mut visuals.widgets.hovered,
            Color32::from_rgb(56, 72, 91),
            Color32::WHITE,
        ),
        (
            &mut visuals.widgets.active,
            Color32::from_rgb(36, 94, 101),
            ACCENT,
        ),
        (
            &mut visuals.widgets.open,
            Color32::from_rgb(50, 65, 84),
            INK,
        ),
    ] {
        item.bg_fill = fill;
        item.weak_bg_fill = fill;
        item.bg_stroke = Stroke::new(1_f32, LINE);
        item.fg_stroke = Stroke::new(1_f32, fg);
        item.corner_radius = egui::CornerRadius::same(4);
        item.expansion = 0.;
    }
    style.visuals = visuals;
    style.spacing.item_spacing = Vec2::new(7., 6.);
    style.spacing.button_padding = Vec2::new(9., 5.);
    style.spacing.interact_size = Vec2::new(36., 24.);
    style.spacing.combo_width = 115.;
    style
        .text_styles
        .insert(egui::TextStyle::Heading, egui::FontId::proportional(17.));
    ctx.set_style(style);
}

pub fn run(
    project: Arc<SharedProject>,
    mcp: bool,
    initial_file: Option<PathBuf>,
) -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1180.0, 760.0])
            .with_min_inner_size([680.0, 480.0]),
        ..Default::default()
    };
    eframe::run_native(
        "AnimationApp",
        options,
        Box::new(move |cc| {
            configure_style(&cc.egui_ctx);
            let mut viewer = Viewer::new(project, mcp);
            if let Some(connected) = viewer.mcp.clone() {
                let ctx = cc.egui_ctx.clone();
                let shared = Arc::clone(&viewer.project);
                std::thread::spawn(move || {
                    if let Err(error) = crate::mcp::serve(shared, || ctx.request_repaint()) {
                        eprintln!("MCP transport: {error}");
                    }
                    connected.store(false, Ordering::Release);
                    ctx.request_repaint();
                });
            }
            if let Some(file) = initial_file {
                viewer.open(&file);
            }
            Ok(Box::new(viewer))
        }),
    )
}

struct Viewer {
    project: Arc<SharedProject>,
    mcp: Option<Arc<AtomicBool>>,
    selected: Option<usize>,
    source: u64,
    camera: Camera,
    rig_tools: RigTools,
    figure: figure::Figure,
    review: review::Review,
    inspection: inspection_panel::Panel,
    mechanics: mechanics::Panel,
    production: production::Panel,
    finish: finish::Panel,
    graph: graph_editor::Panel,
    dynamics: dynamics::Panel,
    graph_bake: Option<std::sync::mpsc::Receiver<anyhow::Result<String>>>,
    filter: String,
    show_mesh: bool,
    error: Option<String>,
    editor: Editor,
    export: ExportPanel,
    files: Workflow,
    notice: Option<String>,
    hierarchy: bool,
    tools: bool,
    compact: bool,
    focus_search: bool,
    reveal: bool,
    tree_order: Vec<usize>,
}

impl Viewer {
    fn new(project: Arc<SharedProject>, mcp: bool) -> Self {
        project.write().unwrap().window_preview = Some(AtomicBool::new(false));
        Self {
            project,
            mcp: mcp.then(|| Arc::new(AtomicBool::new(true))),
            selected: None,
            source: 0,
            camera: Camera::default(),
            rig_tools: RigTools::default(),
            figure: Default::default(),
            review: Default::default(),
            inspection: Default::default(),
            mechanics: Default::default(),
            production: Default::default(),
            finish: Default::default(),
            graph: Default::default(),
            dynamics: Default::default(),
            graph_bake: None,
            filter: String::new(),
            show_mesh: true,
            error: None,
            editor: Editor::default(),
            export: ExportPanel::default(),
            files: Workflow::default(),
            notice: None,
            hierarchy: true,
            tools: true,
            compact: false,
            focus_search: false,
            reveal: false,
            tree_order: Vec::new(),
        }
    }

    fn apply(&mut self, ctx: &egui::Context, revision: u64, action: Action) {
        let mut project = self.project.write().unwrap();
        let committing = matches!(
            &action,
            Action::Group(_)
                | Action::Keys(_, crate::keys::KeyOperation::Upsert { .. })
                | Action::Ik(_, crate::core::IkEdit::SetGoal { .. })
                | Action::Appendage(
                    _,
                    crate::appendage::Edit::UpsertKey { .. } | crate::appendage::Edit::Set { .. }
                )
        );
        if self.figure.enabled && project.clip_id.is_some() && committing {
            if project.has_pose_overrides() {
                self.error = Some("Clear the MCP preview before posing".into());
                return;
            }
            if !self.figure.active() && project.revision != revision {
                self.error = Some("The project changed. Retry the pose.".into());
                return;
            }
            match self.figure.stage_action(&project, action) {
                Ok(()) => {
                    project.playing = false;
                    project.mark_window_preview(true);
                    self.editor.reset_preview();
                    self.error = None;
                    self.notice = Some("Pose staged. Press I to store it.".into());
                }
                Err(e) => self.error = Some(format!("{e:#}")),
            }
            ctx.request_repaint();
            return;
        }
        if self.figure.active() {
            self.error = Some("Store or discard the pose first.".into());
            return;
        }
        if !committing && self.editor.draft_action(&project, self.selected).is_some() {
            self.error = Some("Apply or reset the pose preview first.".into());
            return;
        }
        let message = match &action {
            Action::Seek(_) | Action::SeekClip(..) => None,
            Action::Hitbox(_) => Some("Форма хитбокса применена"),
            Action::Collisions(_) => Some("Настройки коллизий сохранены"),
            Action::NewClip(..) => Some("Clip created"),
            Action::Keys(_, crate::keys::KeyOperation::Move { .. })
            | Action::Appendage(_, crate::appendage::Edit::MoveKey { .. }) => Some("Key moved"),
            Action::Keys(_, crate::keys::KeyOperation::Delete { .. })
            | Action::Ik(_, crate::core::IkEdit::DeleteKey { .. })
            | Action::Appendage(_, crate::appendage::Edit::DeleteKey { .. }) => Some("Key deleted"),
            _ if committing && project.clip_id.is_some() => Some("Key recorded"),
            _ => Some("Changes applied"),
        };
        let result = action.apply(&mut project, revision);
        drop(project);
        match result {
            Ok(created) => {
                match created {
                    Some(CreatedControl::Limb(id)) => self.editor.select_chain(id),
                    Some(CreatedControl::Creature(id)) => self.editor.creature.selected = Some(id),
                    Some(CreatedControl::Tracer(id)) => self.editor.trace.selected = Some(id),
                    None => {}
                }
                self.error = None;
                self.notice = message.map(str::to_owned);
                ctx.request_repaint();
            }
            Err(error) => self.error = Some(format!("{error:#}")),
        }
    }

    fn sidebar(&mut self, ctx: &egui::Context, project: &Project, pose: Option<&Pose>) {
        egui::SidePanel::left("hierarchy")
            .default_width(260.0)
            .width_range(195.0..=(ctx.screen_rect().width() * 0.30).clamp(260.0, 385.0))
            .show(ctx, |ui| {
                ui.add_space(10.0);
                let Some(rig) = &project.rig else {
                    ui.heading("Rig");
                    ui.label(RichText::new("Joint hierarchy").color(MUTED));
                    return;
                };
                let count = rig.nodes.iter().filter(|node| node.joint).count();
                ui.label(
                    RichText::new("HIERARCHY")
                        .size(12.)
                        .strong()
                        .color(MUTED)
                        .extra_letter_spacing(1.4),
                );
                ui.label(
                    RichText::new(format!("{count} joints  ·  {} skins", rig.skins.len()))
                        .color(MUTED),
                );
                ui.add_space(5.0);
                let mut enter = false;
                ui.horizontal(|ui| {
                    let search = ui.add(
                        egui::TextEdit::singleline(&mut self.filter)
                            .desired_width((ui.available_width() - 72.).max(70.))
                            .hint_text("Find joint   Ctrl+F"),
                    );
                    if self.focus_search {
                        search.request_focus();
                        self.focus_search = false;
                    }
                    enter = search.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if ui
                        .add_enabled(!self.filter.is_empty(), egui::Button::new("Clear").small())
                        .clicked()
                    {
                        self.filter.clear();
                        self.reveal = true;
                    }
                });
                let editing = self.editor.draft_action(project, self.selected).is_some();
                let mut found = false;
                let mut picked = false;
                ui.separator();
                let filter = self.filter.trim().to_lowercase();
                let mut depths = vec![0; rig.nodes.len()];
                egui::ScrollArea::vertical()
                    .id_salt("joint-tree")
                    .auto_shrink([false, false])
                    .max_height((ui.available_height() * 0.55).max(78.0))
                    .show(ui, |ui| {
                        for &id in &self.tree_order {
                            let node = &rig.nodes[id];
                            depths[id] = node
                                .parent
                                .map_or(0, |p| depths[p] + usize::from(rig.nodes[p].joint));
                            if node.joint
                                && (filter.is_empty() || node.name.to_lowercase().contains(&filter))
                            {
                                ui.horizontal(|ui| {
                                    if filter.is_empty() {
                                        let indent = depths[id].min(8) as f32 * 13.;
                                        if indent > 0. {
                                            let a = ui.cursor().min + Vec2::new(indent - 8., 0.);
                                            ui.painter().line(
                                                vec![
                                                    a,
                                                    a + Vec2::new(0., 12.),
                                                    a + Vec2::new(8., 12.),
                                                ],
                                                Stroke::new(1_f32, Color32::from_rgb(74, 89, 110)),
                                            );
                                        }
                                        ui.add_space(indent);
                                    }
                                    let row = ui
                                        .add_enabled_ui(!editing, |ui| {
                                            let selected = self.selected == Some(id);
                                            let (rect, response) = ui.allocate_exact_size(
                                                Vec2::new(ui.available_width(), 24.),
                                                Sense::click(),
                                            );
                                            if selected || response.hovered() {
                                                ui.painter().rect_filled(
                                                    rect,
                                                    4.,
                                                    if selected {
                                                        ui.visuals().selection.bg_fill
                                                    } else {
                                                        LINE
                                                    },
                                                );
                                            }
                                            let c = if selected { ACCENT } else { MUTED };
                                            let at = rect.left_center() + Vec2::new(13., 0.);
                                            ui.painter().line_segment(
                                                [at + Vec2::new(-3., 4.), at + Vec2::new(3., -4.)],
                                                Stroke::new(2.6_f32, c),
                                            );
                                            for p in
                                                [at + Vec2::new(-3., 4.), at + Vec2::new(3., -4.)]
                                            {
                                                ui.painter().circle_filled(p, 2.4, c);
                                            }
                                            let label = rect.shrink2(Vec2::new(1., 0.));
                                            ui.painter()
                                                .with_clip_rect(label.intersect(ui.clip_rect()))
                                                .text(
                                                    at + Vec2::new(14., 0.),
                                                    egui::Align2::LEFT_CENTER,
                                                    &node.name,
                                                    egui::FontId::proportional(13.),
                                                    if selected { ACCENT } else { INK },
                                                );
                                            response
                                        })
                                        .inner
                                        .on_hover_text(&node.name);
                                    if !editing && (row.clicked() || enter && !found) {
                                        self.selected = Some(id);
                                        picked = true;
                                    }
                                    if self.reveal && self.selected == Some(id) {
                                        row.scroll_to_me(Some(egui::Align::Center));
                                    }
                                });
                                found = true;
                            }
                        }
                        if !found {
                            ui.label("No matching joints. Try a shorter name.");
                        }
                        self.reveal = false;
                    });
                if picked && self.compact {
                    self.hierarchy = false;
                    self.tools = true;
                }
                ui.separator();
                egui::ScrollArea::vertical()
                    .id_salt("joint-info")
                    .show(ui, |ui| {
                        if let (Some(id), Some(pose)) = (self.selected, pose) {
                            ui.label(
                                RichText::new(&rig.nodes[id].name)
                                    .strong()
                                    .size(16.)
                                    .color(ACCENT),
                            );
                            ui.label(RichText::new(format!("Joint {id}")).color(MUTED));
                            let local = &pose.local[id];
                            let world = pose.world[id].w_axis.truncate().to_array();
                            for (label, xyz) in
                                [("Local • m", local.translation), ("World • m", world)]
                            {
                                ui.label(RichText::new(label).color(MUTED));
                                ui.monospace(format!(
                                    "{:+.3}  {:+.3}  {:+.3}",
                                    xyz[0], xyz[1], xyz[2]
                                ));
                            }
                        }
                        if !rig.warnings.is_empty() {
                            ui.separator();
                            egui::CollapsingHeader::new(format!(
                                "Import notes ({})",
                                rig.warnings.len()
                            ))
                            .show(ui, |ui| {
                                for warning in &rig.warnings {
                                    ui.label(warning);
                                }
                            });
                        }
                    });
            });
    }
}

impl eframe::App for Viewer {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.ui(ctx);
    }
}

impl Viewer {
    fn ui(&mut self, ctx: &egui::Context) {
        if !ctx.style().visuals.dark_mode {
            configure_style(ctx);
        }
        let compact = ctx.screen_rect().width() < 980.;
        if compact != self.compact {
            self.compact = compact;
            self.hierarchy = !compact;
            self.tools = true;
        }
        if self
            .mcp
            .as_ref()
            .is_some_and(|connected| !connected.load(Ordering::Acquire))
        {
            self.mcp = None;
            self.notice = Some("MCP session ended".into());
            self.request(Intent::Close);
        }
        self.close_requested(ctx);
        if !self.blocked()
            && let Some(path) =
                ctx.input(|i| i.raw.dropped_files.first().and_then(|f| f.path.clone()))
        {
            self.open(&path);
        }
        let loaded = self.project.read().unwrap().rig.is_some();
        if self.source != self.project.read().unwrap().source {
            self.figure = Default::default();
            let p = self.project.read().unwrap();
            if self.files.pose_source == Some(p.source)
                || p.rig
                    .as_ref()
                    .is_some_and(|r| matches!(r.name.as_str(), "Roblox-R6.glb" | "Roblox-R15.glb"))
            {
                self.figure.enabled = true;
                self.figure.ghosts = true;
            }
            self.selected = None;
        }
        let shortcuts = !self.blocked()
            && !self.inspection.visible
            && !self.export.visible()
            && !ctx.wants_keyboard_input()
            && !ctx.memory(|m| m.any_popup_open());
        if loaded && shortcuts {
            self.rig_shortcuts(ctx);
        }
        self.top(ctx, loaded, shortcuts);
        if !loaded {
            self.welcome(ctx);
            self.dialogs(ctx);
            return;
        }
        if !self.blocked() {
            self.figure_panel(ctx, shortcuts);
        }
        self.props_panel(ctx);
        self.timeline(ctx, shortcuts && !self.blocked());
        {
            let mut project = self.project.write().unwrap();
            let previous = project.time;
            let dt = ctx.input(|i| i.stable_dt.min(0.2));
            if self.editor.draft_action(&project, self.selected).is_some() {
                project.playing = false;
            } else if self.figure.advance_frames(&mut project, dt) {
                self.review
                    .crossed(previous, project.time, self.figure.range(&project), dt);
                ctx.request_repaint();
            } else if project.playing {
                let duration = project.duration();
                if duration > 0.0 {
                    let mut range = if self.figure.enabled
                        && (self.figure.looping || self.figure.smoothing())
                    {
                        self.figure.range(&project)
                    } else {
                        (0., duration)
                    };
                    if range.1 <= range.0 {
                        range = (0., duration);
                    }
                    let (a, b) = range;
                    let elapsed = dt.min(0.1);
                    project.time = a + ((previous.max(a) - a) + elapsed) % (b - a);
                    self.review
                        .crossed(previous.max(a), project.time, range, elapsed);
                    ctx.request_repaint();
                }
            }
        }
        let shared = Arc::clone(&self.project);
        let guard = shared.read().unwrap();
        let mut stage = self.figure.stage.take();
        if let Some(work) = &mut stage
            && work.smoothing
        {
            work.draft.time = guard.time;
            work.draft.collision_focus = guard.collision_focus;
            work.draft.playing = true;
        }
        let project = stage.as_ref().map_or(&*guard, |s| &s.draft);
        if self.source != project.source {
            self.source = project.source;
            self.tree_order = project.rig.as_deref().map(joint_order).unwrap_or_default();
            self.rig_tools = RigTools::default();
            self.editor = Editor::default();
            self.filter.clear();
            self.selected = project
                .rig
                .as_ref()
                .and_then(|rig| rig.order.iter().copied().find(|&id| rig.nodes[id].joint));
            if let (Some(rig), Ok(pose)) =
                (&project.rig, project.pose(project.clip_id, project.time))
            {
                self.camera.fit(rig, &pose, &project.content.props);
            }
        }
        let preview = self.editor.preview(project, self.selected);
        self.review.blocked = project.content.collisions_on()
            && project
                .safe_preview(project.clip_id, project.time, preview)
                .is_ok_and(|(_, v)| v < 1.);

        let mut invalid_preview = None;
        let pose = project.rig.as_ref().map(|_| {
            project
                .preview_pose(project.clip_id, project.time, preview)
                .or_else(|err| {
                    invalid_preview = Some(format!(
                        "Preview unavailable: {err:#}. Showing the recorded pose."
                    ));
                    project.pose(project.clip_id, project.time)
                })
        });
        let revision = project.revision;
        let mut action = if self.tools {
            self.editor.show(
                ctx,
                project,
                self.selected,
                pose.as_ref().and_then(|pose| pose.as_ref().ok()),
            )
        } else {
            None
        };
        if self.editing_hitbox()
            && let Some(b) = self.editor.contacts.preview()
            && self.selected != Some(b.part)
        {
            self.selected = Some(b.part);
            self.reveal = true;
        }
        if shortcuts
            && !self.editing_hitbox()
            && !self.figure.enabled
            && self.editor.in_keys()
            && !project.playing
            && !self.rig_tools.dragging()
            && ctx.input(|i| i.modifiers.is_none() && i.key_pressed(egui::Key::I))
            && let Some(id) = self.selected
        {
            action = self.editor.insert_pose(project, id);
        }
        if self.hierarchy {
            self.sidebar(
                ctx,
                project,
                pose.as_ref().and_then(|pose| pose.as_ref().ok()),
            );
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(VIEWPORT))
            .show(ctx, |ui| {
                if let (Some(rig), Some(Ok(pose))) = (&project.rig, &pose) {
                    if let Some(message) = invalid_preview {
                        ui.colored_label(Color32::from_rgb(255, 166, 153), message);
                    }
                    let viewport_action = self.draw_rig(ui, project, rig, pose);
                    action = action.take().or(viewport_action);
                } else if let Some(Err(error)) = &pose {
                    ui.label(format!("Could not evaluate pose: {error:#}"));
                }
            });
        let editing = self.editor.draft_action(project, self.selected).is_some();
        guard.mark_window_preview(editing || stage.is_some());
        let pause = guard.playing && editing;
        self.figure.stage = stage;
        drop(guard);
        if pause {
            self.project.write().unwrap().playing = false;
        }
        if let Some(action) = action
            && !self.blocked()
        {
            self.apply(ctx, revision, action);
        }
        if self.figure.active() && !self.blocked() {
            let mut p = shared.write().unwrap();
            match self
                .figure
                .capture(&mut p, &self.editor, self.selected, ctx.input(|i| i.time))
            {
                Ok(true) => {
                    self.editor.reset_preview();
                    self.rig_tools.cancel_drag();
                    self.notice = Some("Take recorded. Playing the selected range.".into());
                    self.error = None;
                }
                Ok(false) => {}
                Err(e) => {
                    self.error = Some(format!("{e:#}"));
                }
            }
            if self.figure.recording() {
                ctx.request_repaint();
            }
        }
        if !self.blocked() && self.export.needs_project() {
            let preview = self
                .editor
                .draft_action(&self.project.read().unwrap(), self.selected)
                .is_some();
            self.export
                .show(ctx, &self.project, preview || self.figure.active());
        }
        self.graph_panel(ctx);
        self.dynamics_window(ctx);
        self.mechanics_panel(ctx);
        self.production_window(ctx);
        self.finish_window(ctx);
        self.inspection_window(ctx);
        self.dialogs(ctx);
    }
}

impl Viewer {
    fn draw_rig(
        &mut self,
        ui: &mut egui::Ui,
        project: &Project,
        rig: &Rig,
        pose: &Pose,
    ) -> Option<Action> {
        self.viewport_header(ui, project);
        let (response, painter) = ui.allocate_painter(ui.available_size(), Sense::click_and_drag());
        let action = self.rig_input(&response, project, rig, pose);
        let projection = self.camera.projection(response.rect);
        let top = Color32::from_rgb(23, 32, 46);
        let mut background = egui::Mesh::default();
        for (point, color) in [
            (response.rect.left_top(), top),
            (response.rect.right_top(), top),
            (response.rect.right_bottom(), VIEWPORT),
            (response.rect.left_bottom(), VIEWPORT),
        ] {
            background.colored_vertex(point, color);
        }
        background.add_triangle(0, 1, 2);
        background.add_triangle(0, 2, 3);
        painter.add(background);
        draw_grid(
            &painter,
            &projection,
            self.camera.center,
            self.camera.radius,
        );
        if self.figure.enabled
            && self.figure.ghosts
            && let Some(id) = project.clip_id
        {
            let times = self.figure.times(project);
            let prev = times.iter().rev().find(|&&t| t < project.time - 0.00001);
            let next = times.iter().find(|&&t| t > project.time + 0.00001);
            for (at, color) in [(prev, AXES[2]), (next, GOLD)] {
                if let Some(&time) = at
                    && let Ok(ghost) = project.pose(Some(id), time)
                {
                    draw_ghost(&painter, &projection, rig, &ghost, color);
                }
            }
        }
        draw_surfaces(
            &painter,
            &projection,
            rig,
            pose,
            &project.content.props,
            self.show_mesh,
        );
        if let Some((settings, series)) = self.editor.trace.overlay(project) {
            draw_trace(&painter, &projection, project, pose, settings, &series);
        }
        self.paint_rig(&response, &painter, &projection, project, rig, pose);
        self.contact_overlay(&painter, &projection, project, rig, pose);
        self.draw_balance(&painter, &projection, project, rig, pose);
        self.draw_graph_trail(&painter, &projection, project);
        self.dynamics.draw(&painter, &projection, project, pose);
        if !self.editing_hitbox()
            && self.figure.enabled
            && !self.rig_tools.hidden
            && !project.playing
        {
            let active = self.editor.shown_goal(project).map(|(id, _)| id);
            for chain in &project.content.chains {
                if !chain.enabled || (active == Some(chain.id) && !self.editor.is_creature()) {
                    continue;
                }
                let center = projection.point(pose.world[chain.tip_id].w_axis.truncate());
                painter.rect_stroke(
                    Rect::from_center_size(center, Vec2::splat(19.)),
                    5.,
                    Stroke::new(1.4_f32, ACCENT),
                    egui::StrokeKind::Middle,
                );
            }
        }
        if !self.editing_hitbox()
            && let Some((id, goal)) = self.editor.shown_goal(project)
        {
            if !self.editor.is_creature()
                && let Some(chain) = project.content.chains.iter().find(|c| c.id == id)
            {
                draw_limits(&painter, &projection, pose, chain);
            }
            let target = projection.point(goal.target);
            let pole = projection.point(goal.pole);
            let gold = GOLD;
            painter.rect_stroke(
                Rect::from_center_size(target, Vec2::splat(25.)),
                6.,
                Stroke::new(4_f32, VIEWPORT),
                egui::StrokeKind::Middle,
            );
            painter.rect_stroke(
                Rect::from_center_size(target, Vec2::splat(25.)),
                6.,
                Stroke::new(2_f32, ACCENT),
                egui::StrokeKind::Middle,
            );
            painter.circle(pole, 8., VIEWPORT, Stroke::new(2_f32, gold));
            painter.circle_filled(pole, 3., gold);
            rig_tools::tag(&painter, target + Vec2::new(13., -31.), "Target", ACCENT);
            rig_tools::tag(
                &painter,
                pole + Vec2::new(10., -24.),
                if self.editor.is_creature() {
                    "Guide"
                } else {
                    "Bend"
                },
                gold,
            );
            if self.editor.is_creature() {
                if let Some(result) = pose
                    .appendages
                    .iter()
                    .find(|result| result.controller_id == id)
                {
                    if let Some(position) = result.achieved_position {
                        painter.line_segment(
                            [projection.point(position), target],
                            Stroke::new(1.25_f32, gold),
                        );
                    }
                    let label = if result.status == "unsupported_pose" {
                        result.detail.clone().unwrap_or_default()
                    } else {
                        result.residual_meters.map_or_else(
                            || result.status.into(),
                            |error| format!("Tentacle target error {error:.3} m"),
                        )
                    };
                    painter.text(
                        response.rect.left_top() + Vec2::new(16.0, 14.0),
                        egui::Align2::LEFT_TOP,
                        label,
                        egui::FontId::proportional(13.0),
                        MUTED,
                    );
                }
            } else if let Some(result) = pose.ik.iter().find(|result| result.chain_id == id) {
                let achieved = projection.point(result.achieved_position);
                painter.line_segment([achieved, target], Stroke::new(1.25_f32, gold));
                let label = match result.bend_degrees {
                    Some(bend) => format!(
                        "Bend {bend:.1}°  ·  Target error {:.3} m",
                        result.residual_meters
                    ),
                    None => result.detail.clone().unwrap_or_default(),
                };
                painter.text(
                    response.rect.left_top() + Vec2::new(16.0, 14.0),
                    egui::Align2::LEFT_TOP,
                    label,
                    egui::FontId::proportional(13.0),
                    MUTED,
                );
            }
        }
        action
    }
}

// Imports may list siblings before descendants. Traverse branches together in the outliner.
fn joint_order(rig: &Rig) -> Vec<usize> {
    let mut children = vec![Vec::new(); rig.nodes.len()];
    let mut stack = Vec::new();
    for &id in rig.order.iter().rev() {
        if let Some(parent) = rig.nodes[id].parent {
            children[parent].push(id);
        } else {
            stack.push(id);
        }
    }
    let mut order = Vec::with_capacity(rig.nodes.len());
    while let Some(node) = stack.pop() {
        order.push(node);
        stack.extend_from_slice(&children[node]);
    }
    order
}

struct Camera {
    center: Vec3,
    radius: f32,
    yaw: f32,
    pitch: f32,
    zoom: f32,
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            center: Vec3::ZERO,
            radius: 1.0,
            yaw: 0.47,
            pitch: 0.26,
            zoom: 1.0,
        }
    }
}

impl Camera {
    fn fit(&mut self, rig: &Rig, pose: &Pose, props: &[crate::props::Prop]) {
        let mut lo = Vec3::splat(f32::INFINITY);
        let mut hi = Vec3::splat(f32::NEG_INFINITY);
        let mut include = |p: Vec3| {
            if p.is_finite() {
                lo = lo.min(p);
                hi = hi.max(p);
            }
        };
        for (_, world) in rig
            .nodes
            .iter()
            .zip(&pose.world)
            .filter(|(node, _)| node.joint)
        {
            include(world.w_axis.truncate());
        }
        for surface in &rig.surfaces {
            for point in rig.display_positions(surface, pose) {
                include(point);
            }
        }
        for item in props {
            let matrix = item.matrix(rig, pose);
            for point in item.parts.iter().flat_map(|part| part.vertices.iter()) {
                include(matrix.transform_point3(*point));
            }
        }
        if lo.is_finite() && hi.is_finite() {
            self.center = lo * 0.5 + hi * 0.5;
            self.radius = (lo.distance(hi) * 0.5).max(0.05);
            self.zoom = 1.0;
        }
    }

    fn projection(&self, rect: Rect) -> Projection {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        let forward = Vec3::new(sy * cp, sp, cy * cp);
        let right = Vec3::Y.cross(forward).normalize();
        Projection {
            center: self.center,
            origin: rect.center(),
            right,
            up: forward.cross(right),
            forward,
            scale: rect.width().min(rect.height()) * 0.43 * self.zoom / self.radius,
        }
    }
}

struct Projection {
    center: Vec3,
    origin: Pos2,
    right: Vec3,
    up: Vec3,
    forward: Vec3,
    scale: f32,
}

impl Projection {
    fn point(&self, p: Vec3) -> Pos2 {
        let v = p - self.center;
        pos2(
            self.origin.x + self.right.dot(v) * self.scale,
            self.origin.y - self.up.dot(v) * self.scale,
        )
    }
}

fn draw_grid(painter: &egui::Painter, view: &Projection, center: Vec3, radius: f32) {
    let step = 10_f32.powf(radius.log10().floor()) * 0.5;
    let base = (center / step).round() * step;
    let center = Vec3::new(base.x, 0.0, base.z);
    for line in -10_i32..=10 {
        let i = line as f32 * step;
        let extent = 10.0 * step;
        let stroke = Stroke::new(
            1.0_f32,
            if line == 0 {
                Color32::from_rgb(48, 67, 85)
            } else {
                Color32::from_rgb(28, 39, 53)
            },
        );
        painter.line_segment(
            [
                view.point(center + Vec3::new(i, 0.0, -extent)),
                view.point(center + Vec3::new(i, 0.0, extent)),
            ],
            stroke,
        );
        painter.line_segment(
            [
                view.point(center + Vec3::new(-extent, 0.0, i)),
                view.point(center + Vec3::new(extent, 0.0, i)),
            ],
            stroke,
        );
    }
}

fn draw_trace(
    painter: &egui::Painter,
    view: &Projection,
    project: &Project,
    pose: &Pose,
    settings: &TraceSettings,
    series: &TraceSeries,
) {
    let basis = match settings.space {
        Space::World => glam::Mat4::IDENTITY,
        Space::Root { node_id } => pose.world[node_id],
    };
    let color = Color32::from_rgb(183, 156, 255);
    let points: Vec<_> = series
        .samples
        .iter()
        .map(|sample| view.point(basis.transform_point3(sample.position)))
        .collect();
    if points
        .iter()
        .any(|point| !point.x.is_finite() || !point.y.is_finite())
    {
        return;
    }
    if points.len() > 1 {
        painter.add(egui::Shape::line(
            points.clone(),
            Stroke::new(1.9_f32, color),
        ));
    }
    let stride = points.len().saturating_sub(1).div_ceil(32).max(1);
    for &point in points.iter().step_by(stride) {
        painter.circle_filled(point, 2.6, color);
    }
    if let Some(&point) = points.last() {
        painter.circle_filled(point, 2.6, color);
    }
    if (settings.start_seconds..=settings.end_seconds).contains(&project.time) {
        let position = pose.world[settings.node_id].transform_point3(settings.local_offset);
        let mark = view.point(position);
        if mark.x.is_finite() && mark.y.is_finite() {
            painter.circle_filled(mark, 4.0, Color32::WHITE);
            painter.circle_stroke(mark, 6.8, Stroke::new(1.5_f32, color));
        }
    }
}

fn draw_limits(painter: &egui::Painter, view: &Projection, pose: &Pose, c: &crate::ik::Chain) {
    let [a, b, d] = c.joints().map(|i| pose.world[i].w_axis.truncate());
    let axis = pose.world[c.mid_id]
        .transform_vector3(c.axis)
        .normalize_or_zero();
    if axis.length_squared() < 0.5 || view.scale < 0.001 {
        return;
    }
    let dir = (b - a).normalize_or_zero();
    let origin = view.point(b);
    let radius = ((b - d).length() * view.scale * 0.44).clamp(22., 55.) / view.scale;
    let arc: Vec<_> = (0..=36)
        .map(|i| {
            let angle =
                c.min_bend_degrees + (c.max_bend_degrees - c.min_bend_degrees) * (i as f32 / 36.);
            view.point(b + glam::Quat::from_axis_angle(axis, angle.to_radians()) * dir * radius)
        })
        .collect();
    for point in [arc[0], arc[36]] {
        painter.line_segment([origin, point], Stroke::new(1_f32, GOLD));
    }
    painter.add(egui::Shape::line(arc, Stroke::new(2_f32, GOLD)));
    let label = format!("{:.0}–{:.0}°", c.min_bend_degrees, c.max_bend_degrees);
    let offset = if origin.x < painter.clip_rect().center().x {
        Vec2::new(-105., 15.)
    } else {
        Vec2::new(38., 15.)
    };
    rig_tools::tag(painter, origin + offset, &label, GOLD);
}

fn draw_ghost(painter: &egui::Painter, view: &Projection, rig: &Rig, pose: &Pose, color: Color32) {
    let mut mesh = egui::Mesh::default();
    for s in &rig.surfaces {
        let pts = rig.display_positions(s, pose);
        let base = mesh.vertices.len() as u32;
        for v in pts {
            mesh.colored_vertex(view.point(v), color.gamma_multiply(0.085));
        }
        for [a, b, c] in &s.triangles {
            mesh.add_triangle(base + *a as u32, base + *b as u32, base + *c as u32);
        }
    }
    painter.add(mesh);
    for &i in &rig.order {
        if rig.nodes[i].joint
            && let Some(parent) = rig.nodes[i].parent
            && rig.nodes[parent].joint
        {
            painter.line_segment(
                [i, parent].map(|j| view.point(pose.world[j].w_axis.truncate())),
                Stroke::new(1.7_f32, color.gamma_multiply(0.55)),
            );
        }
    }
}

fn draw_surfaces(
    painter: &egui::Painter,
    view: &Projection,
    rig: &Rig,
    pose: &Pose,
    props: &[crate::props::Prop],
    show_mesh: bool,
) {
    let mut faces = Vec::new();
    let total: usize = rig
        .surfaces
        .iter()
        .map(|surface| surface.triangles.len())
        .sum();
    let stride = total.div_ceil(60_000).max(1);
    if stride > 1 {
        painter.text(
            painter.clip_rect().right_top() + Vec2::new(-12.0, 12.0),
            egui::Align2::RIGHT_TOP,
            "Simplified mesh preview",
            egui::FontId::proportional(12.0),
            MUTED,
        );
    }
    let mut submit = |points: Vec<Vec3>, triangles: &[[usize; 3]], rgb: [f32; 3], step: usize| {
        for &[a, b, c] in triangles.iter().step_by(step) {
            let [a, b, c] = [points[a], points[b], points[c]];
            if !(a.is_finite() && b.is_finite() && c.is_finite()) {
                continue;
            }
            let normal = (b - a).cross(c - a).normalize_or_zero();
            let light = (view.up * 0.57 + view.forward * 0.81).normalize();
            let shade = 0.27 + 0.66 * normal.dot(light).abs();
            let rim = (1. - normal.dot(view.forward).abs()).powi(3) * 0.12;
            let tone = |c: f32| ((c.max(0.07).powf(0.45) * 0.72 + 0.14) * 255.0 * shade) as u8;
            let color = Color32::from_rgb(
                (f32::from(tone(rgb[0])) * 0.9) as u8,
                (f32::from(tone(rgb[1])) + 10. + 80. * rim) as u8,
                (f32::from(tone(rgb[2])) + 20. + 135. * rim) as u8,
            );
            let depth = view.forward.dot((a + b + c) / 3.0 - view.center);
            faces.push((depth, [view.point(a), view.point(b), view.point(c)], color));
        }
    };
    if show_mesh {
        for surface in &rig.surfaces {
            submit(
                rig.display_positions(surface, pose),
                &surface.triangles,
                surface.color,
                stride,
            );
        }
    }
    for prop in props {
        let world = prop.matrix(rig, pose);
        for part in prop.parts.iter() {
            submit(
                part.vertices
                    .iter()
                    .map(|&v| world.transform_point3(v))
                    .collect(),
                &part.triangles,
                part.color,
                1,
            );
        }
    }
    faces.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    let mut mesh = egui::Mesh::default();
    for (_, triangle, color) in faces {
        let index = mesh.vertices.len() as u32;
        for point in triangle {
            mesh.colored_vertex(point, color);
        }
        mesh.add_triangle(index, index + 1, index + 2);
    }
    painter.add(mesh);
}
