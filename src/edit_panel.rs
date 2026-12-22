use eframe::egui::{self, Context, Pos2, Ui};
use glam::{EulerRot, Quat, Vec3};

use crate::{
    appendage::{Edit as AppendageEdit, Preset},
    core::{IkEdit, Pose, PoseEdit, Preview, Project},
    creature_panel::CreatureEditor,
    ik::{Chain, ChainSetup, Goal},
    keys::KeyOperation,
    trace_panel::TracePanel,
    tracer::Settings as TraceSettings,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Stamp {
    revision: u64,
    clip: Option<usize>,
    time: u32,
}

impl Stamp {
    pub(crate) fn new(project: &Project) -> Self {
        Self {
            revision: project.revision,
            clip: project.clip_id,
            time: project.time.to_bits(),
        }
    }
}

pub enum Action {
    Collisions(Vec<crate::collision::Setting>),
    Hitbox(crate::collision::Hitbox),
    Group(crate::collision::Group),
    Rule(usize, crate::joint::Rule),
    NewClip(String, f32),
    Keys(usize, KeyOperation),
    Seek(f32),
    SeekClip(usize, f32),
    CreateTracer(TraceSettings),
    EditTracer(u64, Option<TraceSettings>),
    ClearOverrides,
    CreateIk(ChainSetup),
    Ik(u64, IkEdit),
    CreateAppendage(String, Preset),
    Appendage(u64, AppendageEdit),
}

pub enum CreatedControl {
    Limb(u64),
    Creature(u64),
    Tracer(u64),
}

impl Action {
    pub fn apply(
        self,
        project: &mut Project,
        revision: u64,
    ) -> anyhow::Result<Option<CreatedControl>> {
        project.check_revision(revision)?;
        let moved = match &self {
            Self::Keys(id, KeyOperation::Move { to_seconds, .. })
            | Self::Appendage(
                _,
                AppendageEdit::MoveKey {
                    clip_id: id,
                    to_seconds,
                    ..
                },
            ) => Some((*id, *to_seconds)),
            _ => None,
        };
        match self {
            Self::Hitbox(b) => project.edit_contacts(revision, Vec::new(), vec![b])?,
            Self::Collisions(settings) => project.configure_collisions(revision, settings)?,
            Self::Group(group) => {
                project.transform_group(revision, group)?;
            }
            Self::NewClip(name, seconds) => {
                project.create_clip(revision, name, seconds)?;
            }
            Self::Rule(node, rule) => project.set_rule(node, rule)?,
            Self::Keys(clip, operation) => project.edit_keys(revision, clip, vec![operation])?,
            Self::Seek(time) => project.set_view(project.clip_id, time)?,
            Self::SeekClip(clip, time) => project.set_view(Some(clip), time)?,
            Self::CreateTracer(settings) => {
                return project
                    .create_tracer(revision, settings)
                    .map(CreatedControl::Tracer)
                    .map(Some);
            }
            Self::EditTracer(id, settings) => project.edit_tracer(revision, id, settings)?,
            Self::ClearOverrides => project.clear_pose(revision)?,
            Self::CreateIk(setup) => {
                return project
                    .create_ik(revision, setup)
                    .map(CreatedControl::Limb)
                    .map(Some);
            }
            Self::Ik(id, edit) => project.edit_ik(revision, id, edit)?,
            Self::CreateAppendage(name, preset) => {
                return project
                    .create_appendage(revision, name, preset)
                    .map(CreatedControl::Creature)
                    .map(Some);
            }
            Self::Appendage(id, edit) => project.edit_appendage(revision, id, edit)?,
        }
        if let Some((id, time)) = moved {
            project.set_view(Some(id), time)?;
        }
        Ok(None)
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Mode {
    #[default]
    Keys,
    Limb,
    Creature,
    Tracers,
}

#[derive(Default)]
pub struct Editor {
    pub contacts: crate::contact_panel::Panel,
    mode: Mode,
    pub creature: CreatureEditor,
    pub trace: TracePanel,
    pub chain_id: Option<u64>,
    joint: Option<JointDraft>,
    goal: Option<GoalDraft>,
    settings: Option<(u64, u64, ChainSettings)>,
    drag: Option<Drag>,
    move_time: f32,
    new_name: String,
    new_duration: Option<f32>,
}

struct JointDraft {
    stamp: Stamp,
    node: usize,
    translation: [f32; 3],
    degrees: [f32; 3],
    scale: [f32; 3],
    changed: bool,
}

impl JointDraft {
    fn new(stamp: Stamp, node: usize, pose: &Pose) -> Self {
        let local = pose.authored[node];
        let (x, y, z) = Quat::from_array(local.rotation)
            .normalize()
            .to_euler(EulerRot::XYZ);
        Self {
            stamp,
            node,
            translation: local.translation,
            degrees: [x, y, z].map(f32::to_degrees),
            scale: local.scale,
            changed: false,
        }
    }

    fn edit(&self) -> PoseEdit {
        let [x, y, z] = self.degrees.map(f32::to_radians);
        PoseEdit {
            node_id: self.node,
            translation: Some(self.translation),
            rotation: Some(Quat::from_euler(EulerRot::XYZ, x, y, z).to_array()),
            scale: Some(self.scale),
        }
    }
}

struct GoalDraft {
    stamp: Stamp,
    id: u64,
    goal: Goal,
    changed: bool,
}
struct Drag {
    stamp: Stamp,
    id: u64,
    pole: bool,
}
struct ChainSettings {
    constrain: bool,
    limits: [[f32; 2]; 3],
    axis: [f32; 3],
    min: f32,
    max: f32,
    enabled: bool,
}

impl Editor {
    // Keep direct manipulation on the solver responsible for this joint.
    pub fn focus_controller(&mut self, p: &Project, node: usize) -> bool {
        if let Some(chain) = p
            .content
            .chains
            .iter()
            .find(|c| c.enabled && [c.root_id, c.mid_id, c.tip_id].contains(&node))
        {
            self.mode = Mode::Limb;
            self.chain_id = Some(chain.id);
            true
        } else if let Some(control) = p
            .content
            .appendages
            .iter()
            .find(|c| c.enabled && c.joints().contains(&node))
        {
            self.mode = Mode::Creature;
            self.creature.selected = Some(control.id);
            true
        } else {
            false
        }
    }

    pub fn select_chain(&mut self, id: u64) {
        self.chain_id = Some(id);
        self.mode = Mode::Limb;
    }

    fn arm_or_leg(tip_id: usize) -> Action {
        Action::CreateIk(ChainSetup {
            name: None,
            tip_id,
            axis: None,
            min_bend_degrees: 0.,
            max_bend_degrees: 150.,
        })
    }

    pub fn in_keys(&self) -> bool {
        self.mode == Mode::Keys
    }
    pub fn dragging(&self) -> bool {
        self.drag.is_some() || self.creature.dragging()
    }
    pub fn preview_joint(&mut self, project: &Project, pose: &Pose, edit: PoseEdit) {
        let mut draft = JointDraft::new(Stamp::new(project), edit.node_id, pose);
        if let Some(t) = edit.translation {
            draft.translation = t;
        }
        if let Some(r) = edit.rotation {
            let (x, y, z) = Quat::from_array(r).to_euler(EulerRot::XYZ);
            draft.degrees = [x, y, z].map(f32::to_degrees);
        }
        draft.changed = true;
        self.joint = Some(draft);
    }
    pub fn insert_pose(&self, p: &Project, node: usize) -> Option<Action> {
        let pose = p.pose(p.clip_id, p.time).ok()?;
        let edit = self
            .preview(p, Some(node))
            .local
            .unwrap_or_else(|| JointDraft::new(Stamp::new(p), node, &pose).edit());
        Some(Action::Keys(
            p.clip_id?,
            KeyOperation::Upsert {
                time_seconds: p.time,
                pose: edit,
            },
        ))
    }
    pub fn draft_action(&self, project: &Project, selected: Option<usize>) -> Option<Action> {
        let preview = self.preview(project, selected);
        if let Some(pose) = preview.local {
            return Some(Action::Keys(
                project.clip_id?,
                KeyOperation::Upsert {
                    time_seconds: project.time,
                    pose,
                },
            ));
        }
        if let Some((id, goal)) = preview.goal {
            return Some(goal_action(id, project, goal));
        }
        preview
            .appendage
            .map(|(id, values)| crate::creature_panel::value_action(id, project, values))
    }

    pub fn reset_preview(&mut self) {
        self.joint = None;
        self.goal = None;
        self.drag = None;
        self.creature.reset_preview();
    }

    pub fn key_times(&self, project: &Project, selected: Option<usize>) -> Vec<f32> {
        let Some(id) = project.clip_id else {
            return Vec::new();
        };
        match self.mode {
            Mode::Limb => project
                .content
                .chains
                .iter()
                .find(|c| Some(c.id) == self.chain_id)
                .and_then(|c| c.keys.get(&id))
                .into_iter()
                .flatten()
                .map(|k| k.time_seconds)
                .collect(),
            Mode::Creature => project
                .content
                .appendages
                .iter()
                .find(|c| Some(c.id) == self.creature.selected)
                .and_then(|c| c.keys.get(&id))
                .into_iter()
                .flatten()
                .map(|k| k.time_seconds)
                .collect(),
            Mode::Keys | Mode::Tracers => {
                let mut times: Vec<_> = project.content.clips[id]
                    .tracks
                    .iter()
                    .filter(|track| Some(track.node) == selected)
                    .flat_map(|track| track.times.iter().copied())
                    .collect();
                times.sort_unstable_by(f32::total_cmp);
                times.dedup();
                times
            }
        }
    }

    pub fn show(
        &mut self,
        ctx: &Context,
        project: &Project,
        joint: Option<usize>,
        pose: Option<&Pose>,
    ) -> Option<Action> {
        let mut action = None;
        if !project
            .content
            .chains
            .iter()
            .any(|chain| Some(chain.id) == self.chain_id)
        {
            self.chain_id = project.content.chains.first().map(|chain| chain.id);
        }
        egui::SidePanel::right("animation-tools")
            .default_width(292.0)
            .width_range(270.0..=(ctx.screen_rect().width() * 0.4).clamp(300.0, 460.0))
            .show(ctx, |ui| {
                ui.add_space(8.0);
                let old_mode = self.mode;
                let editing = self.draft_action(project, joint).is_some();
                ui.add_enabled_ui(!editing, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        ui.spacing_mut().button_padding.x = 6.0;
                        let mut tab = |mode, title: &str| {
                            if ui.selectable_label(!self.contacts.open && self.mode == mode, title).clicked() {
                                self.mode = mode;
                                self.contacts.open = false;
                            }
                        };
                        tab(Mode::Keys, "Keys");
                        let name = project.rig.as_ref().map(|r| r.name.as_str()).unwrap_or("");
                        if name != "Roblox-R6.glb" { tab(Mode::Limb, "Limb IK"); }
                        if !matches!(name, "Roblox-R6.glb" | "Roblox-R15.glb") { tab(Mode::Creature, "Creature"); }
                        tab(Mode::Tracers, "Tracers");
                        if ui.selectable_label(self.contacts.open,"Коллизии").clicked(){self.contacts.open = !self.contacts.open;}
                    })
                });
                if self.mode != old_mode {
                    self.contacts.open=false;
                    self.drag = None;
                    self.creature.cancel_drag();
                }
                ui.separator();
                egui::ScrollArea::vertical().show(ui, |ui| {
                    let (Some(rig), Some(pose)) = (&project.rig, pose) else {
                        ui.label("Open a rig to edit animation.");
                        return;
                    };
                    if self.contacts.open {
                        action=self.contacts.show(ui,project,rig,joint);
                        return;
                    }
                    if let Some(node)=joint
                        && let Some(change)=ui.add_enabled_ui(!editing&&!project.playing,|ui|crate::joint::controls(ui,project,pose,node)).inner {
                        action=Some(change);
                        return;
                    }
                    if self.mode == Mode::Creature {
                        action = self.creature.show(ui, project, rig, pose, joint);
                    } else if self.mode == Mode::Limb {
                        action = self.ik_panel(ui, project, joint);
                    } else if self.mode == Mode::Tracers {
                        action = self.trace.show(ui, project, rig, joint);
                    } else {
                        if project.has_pose_overrides() && ui.button("Clear preview").clicked() {
                            action = Some(Action::ClearOverrides);
                        }
                        egui::CollapsingHeader::new("New clip")
                            .default_open(project.content.clips.is_empty())
                            .show(ui, |ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.new_name)
                                        .hint_text("Clip name"),
                                );
                                ui.add(
                                    egui::DragValue::new(self.new_duration.get_or_insert(1.0))
                                        .speed(0.05)
                                        .range(0.0..=3600.0)
                                        .suffix(" s"),
                                );
                                if ui
                                    .add_enabled(
                                        !self.new_name.trim().is_empty() && !editing,
                                        egui::Button::new("Create clip"),
                                    )
                                    .on_disabled_hover_text(
                                        "Enter a name and finish any pose preview.",
                                    )
                                    .clicked()
                                {
                                    action = Some(Action::NewClip(
                                        self.new_name.clone(),
                                        self.new_duration.unwrap_or(1.0),
                                    ));
                                }
                            });
                        if let (Some(joint), Some(clip)) = (joint, project.clip_id) {
                            ui.separator();
                            ui.horizontal_wrapped(|ui|{
                                ui.label(egui::RichText::new(&rig.nodes[joint].name).size(18.).strong().color(crate::viewport::ACCENT));
                                let chain=project.content.chains.iter().find(|c|c.joints().contains(&joint));
                                let creature=project.content.appendages.iter().find(|c|c.joints().contains(&joint));
                                if let Some(c)=chain {
                                    if ui.add_enabled(!editing,egui::Button::new("Edit IK")).clicked(){self.select_chain(c.id);}
                                } else if let Some(c)=creature {
                                    if ui.add_enabled(!editing,egui::Button::new("Controller")).clicked(){self.mode=Mode::Creature;self.creature.selected=Some(c.id);}
                                } else if rig.name!="Roblox-R6.glb" && rig.nodes[joint].parent.filter(|&id|rig.nodes[id].joint)
                                    .and_then(|id|rig.nodes[id].parent).is_some_and(|id|rig.nodes[id].joint) &&
                                    ui.add_enabled(!editing && !project.playing,egui::Button::new("+ IK target"))
                                    .on_hover_text("Move a hand or foot while preserving both segment lengths. Uses the two parent joints.").clicked(){
                                    action=Some(Self::arm_or_leg(joint));
                                }
                            });
                            ui.label(format!("{:.3} s · Local transform", project.time));
                            action = action
                                .take()
                                .or_else(|| self.key_panel(ui, project, pose, joint, clip));
                        } else {
                            ui.label("Select a clip and a joint to edit keys.");
                        }
                    }
                });
            });
        action
    }

    fn key_panel(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        pose: &Pose,
        node: usize,
        clip: usize,
    ) -> Option<Action> {
        let stamp = Stamp::new(project);
        if self
            .joint
            .as_ref()
            .is_none_or(|draft| draft.stamp != stamp || draft.node != node)
        {
            self.joint = Some(JointDraft::new(stamp, node, pose));
            self.move_time = project.time;
        }
        let draft = self.joint.as_mut().unwrap();
        let mut action = None;
        ui.horizontal(|ui| {
            if ui
                .add(crate::viewport::primary("Set pose key"))
                .on_hover_text("I   Record translation, rotation and scale")
                .clicked()
            {
                action = Some(Action::Keys(
                    clip,
                    KeyOperation::Upsert {
                        time_seconds: project.time,
                        pose: draft.edit(),
                    },
                ));
            }
            if ui
                .add_enabled(draft.changed, egui::Button::new("Reset"))
                .clicked()
                && let Ok(original) = project.pose(project.clip_id, project.time)
            {
                *draft = JointDraft::new(stamp, node, &original);
                ui.ctx().request_repaint();
            }
        });
        let changed = xyz(ui, "Translation · m", &mut draft.translation, 0.01)
            | xyz(ui, "Rotation XYZ · °", &mut draft.degrees, 0.5)
            | xyz(ui, "Scale", &mut draft.scale, 0.01);
        draft.changed |= changed;
        if changed {
            ui.ctx().request_repaint();
        }
        let times = self.key_times(project, Some(node));
        let key_here = times
            .iter()
            .copied()
            .find(|&t| (t - project.time).abs() <= crate::keys::TIME_EPSILON);
        ui.separator();
        ui.label(
            egui::RichText::new(format!("KEYS   {}", times.len()))
                .color(crate::viewport::MUTED)
                .size(12.)
                .strong(),
        );
        if times.is_empty() {
            ui.label("No keys for this joint.");
        }
        egui::ScrollArea::vertical()
            .id_salt("joint-keys")
            .max_height(115.0)
            .show(ui, |ui| {
                for time in times {
                    if ui
                        .selectable_label(key_here == Some(time), format!("{time:.3} s"))
                        .clicked()
                    {
                        action = Some(Action::Seek(time));
                    }
                }
            });
        if let Some(time_seconds) = key_here {
            ui.horizontal_wrapped(|ui| {
                ui.add(
                    egui::DragValue::new(&mut self.move_time)
                        .speed(0.01)
                        .range(0.0..=3600.0)
                        .suffix(" s"),
                );
                if ui.button("Move key").clicked() {
                    action = Some(Action::Keys(
                        clip,
                        KeyOperation::Move {
                            node_id: node,
                            time_seconds,
                            to_seconds: self.move_time,
                        },
                    ));
                }
                if ui.button("Delete key").clicked() {
                    action = Some(Action::Keys(
                        clip,
                        KeyOperation::Delete {
                            node_id: node,
                            time_seconds,
                        },
                    ));
                }
            });
        }
        action
    }

    fn ik_panel(&mut self, ui: &mut Ui, project: &Project, joint: Option<usize>) -> Option<Action> {
        let mut action = None;
        if let Some(tip_id) = joint {
            if let Some(bound) = project
                .content
                .chains
                .iter()
                .find(|c| c.joints().contains(&tip_id))
            {
                if Some(bound.id) == self.chain_id {
                    ui.label(
                        egui::RichText::new("IK target linked").color(crate::viewport::ACCENT),
                    );
                } else if ui
                    .add_enabled(
                        self.preview(project, joint).goal.is_none(),
                        egui::Button::new("Select linked IK"),
                    )
                    .clicked()
                {
                    self.chain_id = Some(bound.id);
                }
            } else if ui
                .button("Add IK for selected joint")
                .on_hover_text("Select a hand or foot. The two parents become the links.")
                .clicked()
            {
                action = Some(Self::arm_or_leg(tip_id));
            }
        } else {
            ui.label("Select a hand or foot to create IK.");
        }
        if let Some(rig) = &project.rig
            && (rig.name != "Roblox-R15.glb" || project.content.chains.len() < 4)
        {
            egui::CollapsingHeader::new("Choose three-bone chain").show(ui, |ui| {
                ui.label("Select shoulder → elbow → wrist, or hip → knee → ankle.");
                for &tip in &rig.order {
                    if !rig.nodes[tip].joint {
                        continue;
                    }
                    let Some(mid) = rig.nodes[tip].parent.filter(|&i| rig.nodes[i].joint) else {
                        continue;
                    };
                    let Some(root) = rig.nodes[mid].parent.filter(|&i| rig.nodes[i].joint) else {
                        continue;
                    };
                    let used = project
                        .content
                        .chains
                        .iter()
                        .any(|c| c.joints().iter().any(|i| [root, mid, tip].contains(i)))
                        || project
                            .content
                            .appendages
                            .iter()
                            .any(|c| c.joints().iter().any(|i| [root, mid, tip].contains(i)));
                    let name = [root, mid, tip]
                        .map(|i| rig.nodes[i].name.as_str())
                        .join(" → ");
                    if ui
                        .add_enabled(!used, egui::Button::new(name))
                        .on_disabled_hover_text("One of these joints is already controlled.")
                        .clicked()
                    {
                        action = Some(Self::arm_or_leg(tip));
                    }
                }
            });
        }
        let chains = &project.content.chains;
        let current = chains.iter().find(|chain| Some(chain.id) == self.chain_id);
        if chains.is_empty() {
            return action;
        }
        ui.add_enabled_ui(self.preview(project, joint).goal.is_none(), |ui| {
            egui::ComboBox::from_id_salt("ik-chain")
                .selected_text(current.map_or("Select chain", |chain| &chain.name))
                .show_ui(ui, |ui| {
                    for chain in chains {
                        ui.selectable_value(&mut self.chain_id, Some(chain.id), &chain.name);
                    }
                })
        });
        let Some(chain) = chains.iter().find(|chain| Some(chain.id) == self.chain_id) else {
            return action;
        };
        let stamp = Stamp::new(project);
        let draft = self.goal_draft(chain, project);
        let mut target = draft.goal.target.to_array();
        let mut pole = draft.goal.pole.to_array();
        let changed = xyz(ui, "Target · world m", &mut target, 0.01);
        let pole_changed = xyz(ui, "Bend handle · world m", &mut pole, 0.01);
        if changed || pole_changed {
            draft.goal = Goal {
                target: target.into(),
                pole: pole.into(),
            };
            draft.changed = true;
            ui.ctx().request_repaint();
        }
        ui.horizontal(|ui| {
            let label = if stamp.clip.is_some() {
                "Set IK key"
            } else {
                "Apply target"
            };
            if ui.add(crate::viewport::primary(label)).clicked() {
                action = Some(goal_action(chain.id, project, draft.goal));
            }
            if ui
                .add_enabled(draft.changed, egui::Button::new("Reset"))
                .clicked()
            {
                draft.goal = chain.sample(stamp.clip, project.sample_time());
                draft.changed = false;
                ui.ctx().request_repaint();
            }
        });
        if let Some(clip_id) = stamp.clip
            && let Some(keys) = chain.keys.get(&clip_id)
        {
            egui::ScrollArea::vertical()
                .id_salt("ik-keys")
                .max_height(95.0)
                .show(ui, |ui| {
                    for key in keys {
                        if ui
                            .selectable_label(
                                (key.time_seconds - project.time).abs() < crate::keys::TIME_EPSILON,
                                format!("{:.3} s · IK", key.time_seconds),
                            )
                            .clicked()
                        {
                            action = Some(Action::Seek(key.time_seconds));
                        }
                    }
                });
            if keys
                .iter()
                .any(|key| (key.time_seconds - project.time).abs() <= crate::keys::TIME_EPSILON)
                && ui.button("Delete IK key").clicked()
            {
                action = Some(Action::Ik(
                    chain.id,
                    IkEdit::DeleteKey {
                        clip_id,
                        time: project.time,
                    },
                ));
            }
        }
        ui.separator();
        ui.label("Joint limits");
        if self
            .settings
            .as_ref()
            .is_none_or(|(id, revision, _)| *id != chain.id || *revision != project.revision)
        {
            self.settings = Some((
                chain.id,
                project.revision,
                ChainSettings {
                    constrain: chain.root_limits.is_some(),
                    limits: chain.root_limits.unwrap_or([[-180., 180.]; 3]),
                    axis: chain.axis.to_array(),
                    min: chain.min_bend_degrees,
                    max: chain.max_bend_degrees,
                    enabled: chain.enabled,
                },
            ));
        }
        let (_, _, settings) = self.settings.as_mut().unwrap();
        ui.checkbox(&mut settings.enabled, "Enable IK");
        xyz(
            ui,
            "Hinge axis · middle joint rest",
            &mut settings.axis,
            0.02,
        );
        ui.horizontal(|ui| {
            ui.label("Bend");
            ui.add(
                egui::DragValue::new(&mut settings.min)
                    .range(0.0..=180.0)
                    .suffix("°"),
            );
            ui.label("to");
            ui.add(
                egui::DragValue::new(&mut settings.max)
                    .range(0.0..=180.0)
                    .suffix("°"),
            );
        });
        if ui.button("Apply limits").clicked() {
            action = Some(Action::Ik(
                chain.id,
                IkEdit::Configure {
                    axis: settings.axis.into(),
                    min_bend_degrees: settings.min,
                    max_bend_degrees: settings.max,
                    enabled: settings.enabled,
                },
            ));
        }
        egui::CollapsingHeader::new("Shoulder / hip limits").show(ui, |ui| {
            ui.checkbox(&mut settings.constrain, "Limit local XYZ from rest");
            ui.label("Degrees · minimum / maximum");
            for (axis, limits) in ["X", "Y", "Z"].into_iter().zip(&mut settings.limits) {
                ui.horizontal(|ui| {
                    ui.label(axis);
                    for v in limits {
                        ui.add(egui::DragValue::new(v).range(-180.0..=180.0).suffix("°"));
                    }
                });
            }
            if ui.button("Apply XYZ limits").clicked() {
                action = Some(Action::Ik(
                    chain.id,
                    IkEdit::RootLimits(settings.constrain.then_some(settings.limits)),
                ));
            }
        });
        if ui.button("Remove chain").clicked() {
            action = Some(Action::Ik(chain.id, IkEdit::Remove));
        }
        action
    }

    pub fn preview(&self, project: &Project, selected: Option<usize>) -> Preview {
        let stamp = Stamp::new(project);
        Preview {
            local: self
                .joint
                .as_ref()
                .filter(|draft| {
                    self.mode == Mode::Keys
                        && draft.changed
                        && draft.stamp == stamp
                        && selected == Some(draft.node)
                })
                .map(JointDraft::edit),
            goal: self
                .goal
                .as_ref()
                .filter(|draft| {
                    self.mode == Mode::Limb
                        && draft.changed
                        && draft.stamp == stamp
                        && self.chain_id == Some(draft.id)
                })
                .map(|draft| (draft.id, draft.goal)),
            appendage: if self.mode == Mode::Creature {
                self.creature.preview(project)
            } else {
                None
            },
        }
    }

    pub fn is_creature(&self) -> bool {
        self.mode == Mode::Creature
    }

    pub fn shown_goal(&self, project: &Project) -> Option<(u64, Goal)> {
        match self.mode {
            Mode::Creature => return self.creature.shown_goal(project),
            Mode::Keys | Mode::Tracers => return None,
            Mode::Limb => {}
        }
        let chain = project
            .content
            .chains
            .iter()
            .find(|chain| chain.enabled && self.chain_id == Some(chain.id))?;
        let goal = self
            .goal
            .as_ref()
            .filter(|draft| draft.stamp == Stamp::new(project) && draft.id == chain.id)
            .map_or_else(
                || chain.sample(project.clip_id, project.sample_time()),
                |draft| draft.goal,
            );
        Some((chain.id, goal))
    }

    pub fn begin_drag(&mut self, project: &Project, id: u64, pole: bool) -> bool {
        if self.is_creature() {
            return self.creature.begin_drag(project, id, pole);
        }
        if project.playing {
            return false;
        }
        let Some(chain) = project.content.chains.iter().find(|chain| chain.id == id) else {
            return false;
        };
        self.goal_draft(chain, project);
        self.drag = Some(Drag {
            stamp: Stamp::new(project),
            id,
            pole,
        });
        true
    }

    pub fn grab_tip(&mut self, p: &Project, id: u64, actual: Vec3) {
        if self.begin_drag(p, id, false)
            && let Some(goal) = self.goal.as_mut()
        {
            goal.goal.target = actual;
        }
    }
    pub fn drag_by(&mut self, project: &Project, delta: Vec3) -> bool {
        if self.is_creature() {
            return self.creature.drag_by(project, delta);
        }
        let Some(drag) = &self.drag else { return false };
        if drag.stamp != Stamp::new(project) {
            self.drag = None;
            return true;
        }
        let Some(draft) = &mut self.goal else {
            return true;
        };
        if drag.pole {
            draft.goal.pole += delta;
        } else {
            // Parallel transport the pole across successive drag directions.
            // A fixed world pole would flip the elbow when the wrist crossed it.
            if let Some(c) = project.content.chains.iter().find(|c| c.id == draft.id)
                && let Ok(pose) = project.pose(project.clip_id, project.time)
            {
                let center = pose.world[c.root_id].w_axis.truncate();
                let a = (draft.goal.target - center).normalize_or_zero();
                let b = (draft.goal.target + delta - center).normalize_or_zero();
                if a.is_normalized() && b.is_normalized() && a.dot(b) > -0.9999 {
                    draft.goal.pole =
                        center + Quat::from_rotation_arc(a, b) * (draft.goal.pole - center);
                }
            }
            draft.goal.target += delta;
        }
        draft.changed = true;
        true
    }

    pub fn finish_drag(&mut self, project: &Project) -> Option<Action> {
        if self.is_creature() {
            return self.creature.finish_drag(project);
        }
        let drag = self.drag.take()?;
        let draft = self.goal.as_ref()?;
        (drag.stamp == Stamp::new(project) && draft.changed)
            .then(|| goal_action(drag.id, project, draft.goal))
    }

    fn goal_draft(&mut self, chain: &Chain, project: &Project) -> &mut GoalDraft {
        let stamp = Stamp::new(project);
        if self
            .goal
            .as_ref()
            .is_none_or(|draft| draft.stamp != stamp || draft.id != chain.id)
        {
            self.goal = Some(GoalDraft {
                stamp,
                id: chain.id,
                goal: chain.sample(stamp.clip, project.sample_time()),
                changed: false,
            });
        }
        self.goal.as_mut().unwrap()
    }
}

pub fn near_handle(pointer: Pos2, end: Pos2, pole: Pos2) -> Option<bool> {
    let target_dist = pointer.distance(end);
    let pole_dist = pointer.distance(pole);
    (target_dist.min(pole_dist) < 16.0).then_some(pole_dist < target_dist)
}

fn goal_action(id: u64, project: &Project, goal: Goal) -> Action {
    Action::Ik(
        id,
        IkEdit::SetGoal {
            at: project.clip_id.map(|clip| (clip, project.time)),
            goal,
        },
    )
}

pub(crate) fn xyz(ui: &mut Ui, label: &str, values: &mut [f32; 3], speed: f32) -> bool {
    ui.label(egui::RichText::new(label).color(crate::viewport::MUTED));
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 5.;
        let w = ((ui.available_width() - 10.) / 3.).floor().max(56.);
        let mut changed = false;
        for (i, (value, axis)) in values.iter_mut().zip(["X ", "Y ", "Z "]).enumerate() {
            let response = ui.add_sized(
                [w, 25.],
                egui::DragValue::new(value)
                    .speed(speed)
                    .prefix(axis)
                    .max_decimals(4),
            );
            let at = response.rect.left_center() + egui::vec2(2., 0.);
            ui.painter().line_segment(
                [at - egui::vec2(0., 8.), at + egui::vec2(0., 8.)],
                egui::Stroke::new(2_f32, crate::viewport::AXES[i]),
            );
            changed |= response.changed();
        }
        changed
    })
    .inner
}
