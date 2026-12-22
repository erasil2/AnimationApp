use crate::core::Project;
use crate::core::Rig;
use anyhow::{Result, ensure};
use glam::{EulerRot, Quat, Vec3};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq)]
pub struct Rule {
    pub frame: Quat,
    pub enabled: bool,
    pub hinge: Option<usize>,
    pub axes: [bool; 3],
    pub bounds: [[f32; 2]; 3],
}
impl Default for Rule {
    fn default() -> Self {
        Self {
            frame: Quat::IDENTITY,
            enabled: false,
            hinge: None,
            axes: [true; 3],
            bounds: [[-180., 180.]; 3],
        }
    }
}
impl Rule {
    pub fn validate(self, rig: &Rig, node: usize) -> Result<()> {
        ensure!(
            rig.nodes.get(node).is_some_and(|n| n.joint)
                && self.frame.is_normalized()
                && self.hinge.is_none_or(|a| a < 3),
            "Invalid local joint frame"
        );
        for [lo, hi] in self.bounds {
            ensure!(
                -180. <= lo && lo <= hi && hi <= 180.,
                "Use a minimum ≤ maximum between -180 and 180°"
            );
        }
        Ok(())
    }
    pub fn direction(self, axis: usize) -> Vec3 {
        self.frame * [Vec3::X, Vec3::Y, Vec3::Z][axis]
    }
    pub fn constrain(self, rest: Quat, current: Quat) -> Quat {
        if !self.enabled {
            return current;
        }
        let q = (rest.inverse() * current).normalize();
        if let Some(axis) = self.hinge {
            let v = self.direction(axis);
            let [a, b] = self.bounds[axis];
            let angle = 2. * q.xyz().dot(v).atan2(q.w);
            let angle = angle
                .sin()
                .atan2(angle.cos())
                .clamp(a.to_radians(), b.to_radians());
            return rest * Quat::from_axis_angle(v, angle);
        }
        let (x, y, z) = (self.frame.inverse() * q * self.frame).to_euler(EulerRot::XYZ);
        let mut angles = [x, y, z];
        for (i, val) in angles.iter_mut().enumerate() {
            let [lo, hi] = self.bounds[i];
            *val = if self.axes[i] {
                val.clamp(lo.to_radians(), hi.to_radians())
            } else {
                0.
            };
        }
        (rest
            * self.frame
            * Quat::from_euler(EulerRot::XYZ, angles[0], angles[1], angles[2])
            * self.frame.inverse())
        .normalize()
    }
}
impl Project {
    pub fn rule(&self, node: usize) -> Rule {
        if let Some(&r) = self.content.rules.get(&node) {
            return r;
        }
        let mut r = Rule::default();
        if let Some(c) = self.content.chains.iter().find(|c| c.mid_id == node) {
            r.enabled = true;
            r.hinge = Some(0);
            r.frame = Quat::from_rotation_arc(Vec3::X, c.axis);
            r.bounds[0] = [c.min_bend_degrees, c.max_bend_degrees];
        }
        r
    }
    pub fn set_rule(&mut self, node: usize, r: Rule) -> Result<()> {
        let rig = self.rig()?;
        r.validate(rig, node)?;
        let mut state = self.content.clone();
        if let Some(chain) = state.chains.iter_mut().find(|c| c.mid_id == node) {
            let h = r.hinge.unwrap_or(0);
            let axis = r.direction(h).normalize();
            let [min, max] = if r.enabled { r.bounds[h] } else { [0., 180.] };
            ensure!(
                min >= 0.,
                "For IK select the positive bend range. Reverse the axis to change direction."
            );
            if chain.axis.distance(axis) > 1e-5 {
                let pose = self.pose(self.clip_id, self.time)?;
                let mid = pose.world[node];
                let origin = mid.w_axis.truncate();
                let rotation = mid.to_scale_rotation_translation().1;
                let turn = Quat::from_rotation_arc(rotation * chain.axis, rotation * axis);
                // Rotate the pole together with the hinge, avoiding a shoulder roll at rest.
                let mut g = chain.sample(self.clip_id, self.sample_time());
                let (old_axis, old_pole) = chain.calibrated(g);
                let pivot = pose.world[chain.root_id].w_axis.truncate();
                let dir = (g.target - pivot).normalize_or_zero();
                let side = dir.cross(rotation * axis).normalize_or_zero();
                let radius = g.pole.distance(origin).max(0.2);
                g.pole = if side.length_squared() > 0.5 {
                    origin + side * radius
                } else {
                    origin + turn * (g.pole - origin)
                };
                let bent = pose.ik.iter().any(|v| {
                    v.chain_id == chain.id && v.bend_degrees.is_some_and(|angle| angle > 0.01)
                });
                chain.calibration = bent.then_some((g, old_axis, old_pole));
                if let Some(id) = self
                    .clip_id
                    .filter(|id| chain.keys.get(id).is_some_and(|k| !k.is_empty()))
                {
                    chain.set_goal(Some((id, self.time)), g)?;
                } else {
                    chain.goal = g;
                }
            }
            chain.axis = axis;
            chain.min_bend_degrees = min;
            chain.max_bend_degrees = max;
        }
        state.rules.insert(node, r);
        state.validate(rig)?;
        self.commit(state);
        Ok(())
    }
}

#[cfg(feature = "desktop")]
pub fn controls(
    ui: &mut eframe::egui::Ui,
    p: &Project,
    pose: &crate::core::Pose,
    node: usize,
) -> Option<crate::edit_panel::Action> {
    use crate::{core::IkEdit, edit_panel::Action};
    use eframe::egui;
    let rig = p.rig().ok()?;
    let c = p.content.chains.iter().find(|c| c.mid_id == node);
    // A valid IK hinge must be perpendicular to both rest segments.
    let usable = |candidate: Rule| {
        c.is_none_or(|chain| {
            let mid = rig.nodes[node].rest;
            let axis = candidate.direction(candidate.hinge.unwrap_or(0));
            let upper = Quat::from_array(mid.rotation).inverse()
                * Vec3::from(mid.translation).normalize_or_zero();
            let lower = Vec3::from(rig.nodes[chain.tip_id].rest.translation).normalize_or_zero();
            axis.dot(upper).abs() < 0.005 && axis.dot(lower).abs() < 0.005
        })
    };
    let original = p.rule(node);
    let mut r = original;
    let mut result = None;
    egui::CollapsingHeader::new(format!("Оси · {}", rig.nodes[node].name))
        .id_salt(("axes", node))
        .show(ui, |ui| {
            ui.label("Локальные оси · шаг 45°");
            ui.horizontal_wrapped(|ui| {
                for (axis, name) in [Vec3::X, Vec3::Y, Vec3::Z].into_iter().zip(["X", "Y", "Z"]) {
                    for sign in [-1., 1.] {
                        let mut next = r;
                        next.frame = (r.frame
                            * Quat::from_axis_angle(axis, sign * std::f32::consts::FRAC_PI_4))
                        .normalize();
                        if ui
                            .add_enabled(
                                usable(next),
                                egui::Button::new(format!("{name}{:+}°", sign * 45.)).small(),
                            )
                            .on_disabled_hover_text(
                                "Ось шарнира должна оставаться поперёк обеих костей",
                            )
                            .clicked()
                        {
                            r = next;
                        }
                    }
                }
            });
            ui.checkbox(&mut r.enabled, "Ограничить вращение");
            if r.enabled {
                let mut hinge = r.hinge.is_some();
                if ui
                    .add_enabled(c.is_none(), egui::Checkbox::new(&mut hinge, "Шарнир"))
                    .on_disabled_hover_text("В двухзвенной IK средний сустав всегда шарнирный")
                    .changed()
                {
                    r.hinge = hinge.then_some(0);
                    if hinge {
                        r.bounds[0] = [0., 135.];
                    }
                }
                if let Some(h) = r.hinge {
                    ui.horizontal(|ui| {
                        ui.label("Ось");
                        for (i, name) in ["X", "Y", "Z"].into_iter().enumerate() {
                            let next = Rule {
                                hinge: Some(i),
                                ..r
                            };
                            if ui
                                .add_enabled(usable(next), egui::SelectableLabel::new(i == h, name))
                                .on_disabled_hover_text("Ось вдоль кости недоступна для сгиба")
                                .clicked()
                            {
                                r.bounds.swap(h, i);
                                r.hinge = Some(i);
                            }
                        }
                    });
                }
                for (i, name) in ["X", "Y", "Z"].into_iter().enumerate() {
                    if r.hinge.is_some_and(|h| h != i) {
                        continue;
                    }
                    ui.horizontal(|ui| {
                        if r.hinge.is_none() {
                            ui.checkbox(&mut r.axes[i], name);
                        } else {
                            ui.label(name);
                        }
                        let floor = if c.is_some() { 0. } else { -180. };
                        let [lo, hi] = &mut r.bounds[i];
                        ui.add(
                            egui::DragValue::new(lo)
                                .prefix("Мин ")
                                .suffix("°")
                                .range(floor..=*hi)
                                .speed(0.5),
                        );
                        ui.add(
                            egui::DragValue::new(hi)
                                .prefix("Макс ")
                                .suffix("°")
                                .range(*lo..=180.)
                                .speed(0.5),
                        );
                    });
                }
            }
            if let Some(chain) = c.filter(|c| c.enabled)
                && let Some(current) = pose
                    .ik
                    .iter()
                    .find(|i| i.chain_id == chain.id)
                    .and_then(|i| i.bend_degrees)
            {
                let mut angle = current;
                if ui
                    .add(
                        egui::Slider::new(
                            &mut angle,
                            chain.min_bend_degrees..=chain.max_bend_degrees,
                        )
                        .text("Сгиб °"),
                    )
                    .changed()
                {
                    let [root, mid, tip] = chain.joints().map(|i| pose.world[i].w_axis.truncate());
                    let axis = pose.world[node]
                        .transform_vector3(chain.axis)
                        .normalize_or_zero();
                    let target = mid
                        + Quat::from_axis_angle(axis, (angle - current).to_radians()) * (tip - mid);
                    let pole = mid + (target - root).normalize_or_zero().cross(axis) * 0.5;
                    result = Some(Action::Ik(
                        chain.id,
                        IkEdit::SetGoal {
                            at: p.clip_id.map(|id| (id, p.time)),
                            goal: crate::ik::Goal { target, pole },
                        },
                    ));
                }
            }
            if r != original {
                result = Some(Action::Rule(node, r));
            }
        });
    result
}
