use eframe::egui::{self, Ui};
use glam::Vec3;

use crate::{
    appendage::{Controller, Edit, Hinge, Preset, Values},
    core::{Pose, Project, Rig},
    edit_panel::{Action, Stamp, xyz},
    ik::Goal,
    keys::TIME_EPSILON,
};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Kind {
    #[default]
    Tentacle,
    Tail,
    Claw,
}

struct Draft {
    id: u64,
    stamp: Stamp,
    values: Values,
    changed: bool,
}

struct Drag {
    id: u64,
    stamp: Stamp,
    guide: bool,
}

#[derive(Default)]
pub struct CreatureEditor {
    pub selected: Option<u64>,
    kind: Kind,
    binding: Option<(Kind, usize, usize)>,
    draft: Option<Draft>,
    drag: Option<Drag>,
    settings: Option<(u64, u64, Preset, bool)>,
    move_time: f32,
}

impl CreatureEditor {
    pub fn dragging(&self) -> bool {
        self.drag.is_some()
    }
    pub fn reset_preview(&mut self) {
        self.draft = None;
        self.cancel_drag();
    }
    pub fn show(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        rig: &Rig,
        pose: &Pose,
        joint: Option<usize>,
    ) -> Option<Action> {
        let controllers = &project.content.appendages;
        if !controllers
            .iter()
            .any(|controller| self.selected == Some(controller.id))
        {
            self.selected = controllers.first().map(|controller| controller.id);
        }
        let mut action = None;
        egui::CollapsingHeader::new("Bind controller")
            .default_open(controllers.is_empty())
            .show(ui, |ui| {
                action = self.bind(ui, rig, pose, joint);
            });
        let Some(mut id) = self.selected else {
            return action;
        };
        let current = controllers
            .iter()
            .find(|controller| controller.id == id)
            .unwrap();
        ui.add_enabled_ui(self.preview(project).is_none(), |ui| {
            egui::ComboBox::from_id_salt("creature-controller")
                .selected_text(&current.name)
                .show_ui(ui, |ui| {
                    for controller in controllers {
                        ui.selectable_value(
                            &mut id,
                            controller.id,
                            format!("{} · {}", controller.name, controller.preset.kind()),
                        );
                    }
                })
        });
        self.selected = Some(id);
        let controller = controllers
            .iter()
            .find(|controller| controller.id == id)
            .unwrap();
        let edit = self.channels(ui, project, controller);
        let settings = self.settings(ui, project, controller);
        action.or(edit).or(settings)
    }

    fn bind(
        &mut self,
        ui: &mut Ui,
        rig: &Rig,
        pose: &Pose,
        joint: Option<usize>,
    ) -> Option<Action> {
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.kind, Kind::Tentacle, "Tentacle");
            ui.selectable_value(&mut self.kind, Kind::Tail, "Tail");
            ui.selectable_value(&mut self.kind, Kind::Claw, "Claw");
        });
        let Some(joint) = joint else {
            ui.label("Select a tip or a claw branch in the rig.");
            return None;
        };
        ui.label(format!(
            "{}: {}",
            if self.kind == Kind::Claw {
                "Left branch"
            } else {
                "Tip"
            },
            rig.nodes[joint].name
        ));
        let choices = if self.kind == Kind::Claw {
            rig.nodes
                .iter()
                .enumerate()
                .filter_map(|(id, node)| {
                    (id != joint
                        && node.joint
                        && node.parent.is_some()
                        && node.parent == rig.nodes[joint].parent)
                        .then_some(id)
                })
                .collect()
        } else {
            let mut ancestors = Vec::new();
            let mut parent = rig.nodes[joint].parent;
            while let Some(id) = parent.filter(|&id| rig.nodes[id].joint) {
                ancestors.push(id);
                parent = rig.nodes[id].parent;
            }
            if self.kind == Kind::Tentacle && !ancestors.is_empty() {
                ancestors.remove(0);
            }
            ancestors
        };
        if choices.is_empty() {
            ui.label(if self.kind == Kind::Claw {
                "Pick a joint with a sibling branch."
            } else {
                "Pick a tip with enough consecutive parent joints."
            });
            return None;
        }
        let mut other = self
            .binding
            .filter(|(kind, bound, other)| {
                *kind == self.kind && *bound == joint && choices.contains(other)
            })
            .map_or(choices[0], |(_, _, other)| other);
        let label = if self.kind == Kind::Claw {
            "Right branch"
        } else {
            "Base"
        };
        egui::ComboBox::from_id_salt("appendage-binding")
            .selected_text(format!("{label}: {}", rig.nodes[other].name))
            .show_ui(ui, |ui| {
                for id in choices {
                    ui.selectable_value(&mut other, id, &rig.nodes[id].name);
                }
            });
        self.binding = Some((self.kind, joint, other));
        if !ui.button("Add controller").clicked() {
            return None;
        }
        let preset = match self.kind {
            Kind::Tentacle => Preset::Tentacle {
                root_id: other,
                tip_id: joint,
                max_joint_bend_degrees: 100.0,
            },
            Kind::Tail => Preset::Tail {
                root_id: other,
                tip_id: joint,
                axis: Vec3::Z,
                max_bend_degrees: 180.0,
            },
            Kind::Claw => Preset::Claw {
                left_id: joint,
                right_id: other,
                left: opening_hinge(pose, joint, other, -1.0),
                right: opening_hinge(pose, other, joint, 1.0),
            },
        };
        Some(Action::CreateAppendage(
            rig.nodes[joint].name.clone(),
            preset,
        ))
    }

    fn channels(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        controller: &Controller,
    ) -> Option<Action> {
        let mut action = None;
        let draft = self.draft(project, controller);
        let changed = match &mut draft.values {
            Values::Tentacle { target, guide } => {
                let mut t = target.to_array();
                let mut g = guide.to_array();
                let changed = xyz(ui, "Tip target · world m", &mut t, 0.01)
                    | xyz(ui, "Bend guide · world m", &mut g, 0.01);
                *target = t.into();
                *guide = g.into();
                changed
            }
            Values::Tail { bend_degrees } => {
                let Preset::Tail {
                    max_bend_degrees, ..
                } = controller.preset
                else {
                    unreachable!()
                };
                ui.add(
                    egui::Slider::new(bend_degrees, -max_bend_degrees..=max_bend_degrees)
                        .text("Bend")
                        .suffix("°"),
                )
                .changed()
            }
            Values::Claw { opening } => {
                let mut percent = *opening * 100.0;
                let changed = ui
                    .add(
                        egui::Slider::new(&mut percent, 0.0..=100.0)
                            .text("Opening")
                            .suffix("%"),
                    )
                    .changed();
                if changed {
                    *opening = percent / 100.0;
                }
                changed
            }
        };
        draft.changed |= changed;
        if changed {
            ui.ctx().request_repaint();
        }
        ui.horizontal(|ui| {
            let label = if project.clip_id.is_some() {
                "Set controller key"
            } else {
                "Apply value"
            };
            if ui.button(label).clicked() {
                action = Some(value_action(controller.id, project, draft.values));
            }
            if ui
                .add_enabled(draft.changed, egui::Button::new("Reset"))
                .clicked()
            {
                draft.values = controller.sample(project.clip_id, project.sample_time());
                draft.changed = false;
                ui.ctx().request_repaint();
            }
        });
        if let Some(clip_id) = project.clip_id
            && let Some(keys) = controller.keys.get(&clip_id)
        {
            let mut here = None;
            egui::ScrollArea::vertical()
                .id_salt("creature-keys")
                .max_height(110.0)
                .show(ui, |ui| {
                    for key in keys {
                        let selected = (key.time_seconds - project.time).abs() <= TIME_EPSILON;
                        if selected {
                            here = Some(key.time_seconds);
                        }
                        if ui
                            .selectable_label(selected, format!("{:.3} s", key.time_seconds))
                            .clicked()
                        {
                            action = Some(Action::Seek(key.time_seconds));
                        }
                    }
                });
            if let Some(time_seconds) = here {
                ui.horizontal_wrapped(|ui| {
                    ui.add(
                        egui::DragValue::new(&mut self.move_time)
                            .speed(0.02)
                            .range(0.0..=3600.0)
                            .suffix(" s"),
                    );
                    if ui.button("Move key").clicked() {
                        action = Some(Action::Appendage(
                            controller.id,
                            Edit::MoveKey {
                                clip_id,
                                time_seconds,
                                to_seconds: self.move_time,
                            },
                        ));
                    }
                    if ui.button("Delete key").clicked() {
                        action = Some(Action::Appendage(
                            controller.id,
                            Edit::DeleteKey {
                                clip_id,
                                time_seconds,
                            },
                        ));
                    }
                });
            }
        }
        action
    }

    fn settings(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        controller: &Controller,
    ) -> Option<Action> {
        if self
            .settings
            .is_none_or(|(id, revision, _, _)| id != controller.id || revision != project.revision)
        {
            self.settings = Some((
                controller.id,
                project.revision,
                controller.preset,
                controller.enabled,
            ));
        }
        let (_, _, preset, enabled) = self.settings.as_mut().unwrap();
        let mut action = None;
        egui::CollapsingHeader::new("Controller settings").show(ui, |ui| {
            ui.checkbox(enabled, "Enable controller");
            match preset {
                Preset::Tentacle {
                    max_joint_bend_degrees,
                    ..
                } => {
                    ui.label("Max swing per joint");
                    ui.add(
                        egui::DragValue::new(max_joint_bend_degrees)
                            .range(0.0..=180.0)
                            .suffix("°"),
                    );
                }
                Preset::Tail {
                    axis,
                    max_bend_degrees,
                    ..
                } => {
                    let mut direction = axis.to_array();
                    xyz(ui, "Local bend axis", &mut direction, 0.02);
                    *axis = direction.into();
                    ui.label("Max total bend");
                    ui.add(
                        egui::DragValue::new(max_bend_degrees)
                            .range(0.0..=180.0)
                            .suffix("°"),
                    );
                }
                Preset::Claw { left, right, .. } => {
                    hinge_settings(ui, "Left branch", left);
                    hinge_settings(ui, "Right branch", right);
                }
            }
            ui.horizontal(|ui| {
                if ui.button("Apply settings").clicked() {
                    action = Some(Action::Appendage(
                        controller.id,
                        Edit::Configure {
                            preset: *preset,
                            enabled: *enabled,
                        },
                    ));
                }
                if ui.button("Remove").clicked() {
                    action = Some(Action::Appendage(controller.id, Edit::Remove));
                }
            });
        });
        action
    }

    fn draft(&mut self, project: &Project, controller: &Controller) -> &mut Draft {
        let stamp = Stamp::new(project);
        if self
            .draft
            .as_ref()
            .is_none_or(|draft| draft.id != controller.id || draft.stamp != stamp)
        {
            self.draft = Some(Draft {
                id: controller.id,
                stamp,
                values: controller.sample(project.clip_id, project.sample_time()),
                changed: false,
            });
            self.move_time = project.time;
        }
        self.draft.as_mut().unwrap()
    }

    pub fn preview(&self, project: &Project) -> Option<(u64, Values)> {
        self.draft
            .as_ref()
            .filter(|draft| {
                draft.changed
                    && draft.stamp == Stamp::new(project)
                    && self.selected == Some(draft.id)
            })
            .map(|draft| (draft.id, draft.values))
    }

    pub fn shown_goal(&self, project: &Project) -> Option<(u64, Goal)> {
        let controller = project
            .content
            .appendages
            .iter()
            .find(|controller| controller.enabled && self.selected == Some(controller.id))?;
        let current = self.preview(project).map_or_else(
            || controller.sample(project.clip_id, project.sample_time()),
            |(_, values)| values,
        );
        match current {
            Values::Tentacle { target, guide } => Some((
                controller.id,
                Goal {
                    target,
                    pole: guide,
                },
            )),
            _ => None,
        }
    }

    pub fn begin_drag(&mut self, project: &Project, id: u64, guide: bool) -> bool {
        if project.playing {
            return false;
        }
        let Some(controller) = project
            .content
            .appendages
            .iter()
            .find(|controller| controller.id == id)
        else {
            return false;
        };
        self.draft(project, controller);
        self.drag = Some(Drag {
            id,
            stamp: Stamp::new(project),
            guide,
        });
        true
    }

    pub fn drag_by(&mut self, project: &Project, delta: Vec3) -> bool {
        let Some(drag) = &self.drag else {
            return false;
        };
        if drag.stamp != Stamp::new(project) {
            self.drag = None;
            return true;
        }
        if let Some(draft) = &mut self.draft
            && let Values::Tentacle { target, guide } = &mut draft.values
        {
            if drag.guide {
                *guide += delta;
            } else {
                *target += delta;
            }
            draft.changed = true;
        }
        true
    }

    pub fn finish_drag(&mut self, project: &Project) -> Option<Action> {
        let drag = self.drag.take()?;
        let draft = self.draft.as_ref()?;
        (drag.stamp == Stamp::new(project) && draft.changed)
            .then(|| value_action(drag.id, project, draft.values))
    }

    pub fn cancel_drag(&mut self) {
        self.drag = None;
    }
}

pub(crate) fn value_action(id: u64, project: &Project, values: Values) -> Action {
    Action::Appendage(
        id,
        match project.clip_id {
            Some(clip_id) => Edit::UpsertKey {
                clip_id,
                time_seconds: project.time,
                values,
            },
            None => Edit::Set { values },
        },
    )
}

fn opening_hinge(pose: &Pose, branch: usize, other: usize, fallback_sign: f32) -> Hinge {
    let transform = pose.world[branch];
    let sibling = pose.world[other];
    let outward = (transform.w_axis - sibling.w_axis)
        .truncate()
        .try_normalize()
        .or_else(|| {
            (transform.y_axis - sibling.y_axis)
                .truncate()
                .try_normalize()
        })
        .unwrap_or(Vec3::ZERO);
    // With a Blender joint's local +Y as the branch direction, choose
    // the perpendicular rotation that moves it away from its sibling.
    let x_motion = transform.transform_vector3(Vec3::Z).dot(outward);
    let z_motion = -transform.transform_vector3(Vec3::X).dot(outward);
    let (axis, motion) = if x_motion.abs() > z_motion.abs() {
        (Vec3::X, x_motion)
    } else {
        (Vec3::Z, z_motion)
    };
    Hinge {
        axis: if motion.abs() < 1e-6 {
            Vec3::Z * fallback_sign
        } else if motion < 0.0 {
            -axis
        } else {
            axis
        },
        closed_degrees: 0.0,
        open_degrees: 45.0,
    }
}

fn hinge_settings(ui: &mut Ui, label: &str, hinge: &mut Hinge) {
    let mut axis = hinge.axis.to_array();
    xyz(ui, label, &mut axis, 0.02);
    hinge.axis = axis.into();
    ui.horizontal(|ui| {
        ui.add(
            egui::DragValue::new(&mut hinge.closed_degrees)
                .range(-180.0..=180.0)
                .prefix("Closed ")
                .suffix("°"),
        );
        ui.add(
            egui::DragValue::new(&mut hinge.open_degrees)
                .range(-180.0..=180.0)
                .prefix("Open ")
                .suffix("°"),
        );
    });
}
