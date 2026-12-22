use super::*;
use crate::{
    core::{LocalTransform, PoseEdit},
    edit_panel::Stamp,
    keys::KeyOperation,
};
use egui::{Key, PointerButton};
use glam::{Mat4, Quat};

const RING: f32 = 39.;

#[derive(Default, Clone, Copy, PartialEq)]
enum Tool {
    #[default]
    Rotate,
    Move,
}

#[derive(Default)]
pub(super) struct RigTools {
    tool: Tool,
    pub(super) hidden: bool,
    drag: Option<JointDrag>,
    cancelled: bool,
}

impl RigTools {
    pub(super) fn cancel_drag(&mut self) {
        self.drag = None;
        self.cancelled = true;
    }
    pub(super) fn dragging(&self) -> bool {
        self.drag.is_some()
    }
}
struct JointDrag {
    node: usize,
    stamp: Stamp,
    start: Pos2,
    pivot: Pos2,
    base: LocalTransform,
    to_local: Mat4,
    tool: Tool,
    axis: Option<Vec3>,
    edit: Option<PoseEdit>,
}

#[derive(Clone, Copy)]
enum Hit {
    Joint(usize),
    Bone(usize),
    Ring(usize),
    Axis(usize, Vec3),
}
impl Hit {
    fn node(self) -> usize {
        match self {
            Self::Joint(n) | Self::Bone(n) | Self::Ring(n) | Self::Axis(n, _) => n,
        }
    }
}

fn parent(rig: &Rig, node: usize) -> Option<usize> {
    let mut p = rig.nodes[node].parent;
    while let Some(i) = p {
        if rig.nodes[i].joint {
            return Some(i);
        }
        p = rig.nodes[i].parent;
    }
    None
}
fn distance(pos: Pos2, a: Pos2, b: Pos2) -> f32 {
    let d = b - a;
    let t = ((pos - a).dot(d) / d.length_sq().max(0.001)).clamp(0., 1.);
    pos.distance(a + t * d)
}
fn axis_vector(view: &Projection, axis: Vec3) -> Vec2 {
    Vec2::new(axis.dot(view.right), -axis.dot(view.up))
}

impl Viewer {
    pub(super) fn editing_hitbox(&self) -> bool {
        self.tools && self.editor.contacts.open && self.editor.contacts.bones
    }
    fn edit_keys_here(&self, p: &Project) -> bool {
        !self.editing_hitbox()
            && self.editor.in_keys()
            && p.clip_id.is_some()
            && !p.playing
            && !self.rig_tools.hidden
            && !p.has_pose_overrides()
    }

    pub(super) fn viewport_header(&mut self, ui: &mut egui::Ui, p: &Project) {
        egui::Frame::new()
            .fill(Color32::from_rgb(33, 41, 54))
            .inner_margin(5.)
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.spacing_mut().button_padding.x = 6.;
                ui.spacing_mut().item_spacing.x = 4.;
                ui.horizontal_wrapped(|ui| {
                    if self.editor.in_keys() {
                        ui.add_enabled_ui(
                            p.clip_id.is_some() && !p.playing && !p.has_pose_overrides(),
                            |ui| {
                                if ui
                                    .selectable_value(
                                        &mut self.rig_tools.tool,
                                        Tool::Rotate,
                                        "Rotate",
                                    )
                                    .on_hover_text("R   Drag a bone or the rotation ring")
                                    .clicked()
                                    | ui.selectable_value(
                                        &mut self.rig_tools.tool,
                                        Tool::Move,
                                        "Move",
                                    )
                                    .on_hover_text("G   Drag a joint or an axis arrow")
                                    .clicked()
                                {
                                    self.rig_tools.hidden = false;
                                }
                            },
                        );
                    } else {
                        ui.colored_label(
                            ACCENT,
                            if self.editor.is_creature() {
                                "Creature"
                            } else if self.editor.shown_goal(p).is_some() {
                                "IK handles"
                            } else {
                                "Inspect"
                            },
                        );
                    }
                    ui.separator();
                    let mut visible = !self.rig_tools.hidden;
                    if ui
                        .toggle_value(&mut visible, "Bones")
                        .on_hover_text("B   Toggle skeleton overlay")
                        .changed()
                    {
                        self.rig_tools.hidden = !visible;
                    }
                    if ui.available_width() > 120. {
                        ui.separator();
                        if ui.button("Front").clicked() {
                            self.camera.yaw = 0.;
                            self.camera.pitch = 0.;
                        }
                        if ui.button("Side").clicked() {
                            self.camera.yaw = TAU * 0.25;
                            self.camera.pitch = 0.;
                        }
                        if ui.available_width() > 57.
                            && ui
                                .button("3D")
                                .on_hover_text("Default three-quarter view")
                                .clicked()
                        {
                            self.camera.yaw = Camera::default().yaw;
                            self.camera.pitch = Camera::default().pitch;
                        }
                    }
                });
            });
    }

    pub(super) fn rig_shortcuts(&mut self, ctx: &egui::Context) {
        if self.rig_tools.drag.is_some() || self.editor.dragging() {
            return;
        }
        ctx.input(|i| {
            if !i.modifiers.is_none() {
                return;
            }
            if i.key_pressed(Key::B) {
                self.rig_tools.hidden = !self.rig_tools.hidden;
            }
            if !self.editor.in_keys() {
                return;
            }
            for (key, tool) in [(Key::G, Tool::Move), (Key::R, Tool::Rotate)] {
                if i.key_pressed(key) {
                    self.rig_tools.tool = tool;
                    self.rig_tools.hidden = false;
                }
            }
        });
    }

    fn pick(
        &self,
        cursor: Pos2,
        view: &Projection,
        p: &Project,
        rig: &Rig,
        pose: &Pose,
    ) -> Option<Hit> {
        if self.rig_tools.hidden {
            return None;
        }
        let xy = |n: usize| view.point(pose.world[n].w_axis.truncate());
        let joints = rig.order.iter().copied().filter(|&i| rig.nodes[i].joint);
        let closest = joints
            .clone()
            .map(|i| (i, xy(i).distance(cursor)))
            .filter(|(_, d)| *d <= 10.)
            .min_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((n, _)) = closest {
            return Some(Hit::Joint(n));
        }
        // Segment centres on a six-part avatar are draggable handles too.
        if rig.name == "Roblox-R6.glb" {
            for &i in &rig.order {
                let name = &rig.nodes[i].name;
                let span = if name.ends_with(" Arm") {
                    0.58
                } else if name.ends_with(" Leg") {
                    0.72
                } else {
                    continue;
                };
                let end = view.point(pose.world[i].transform_point3(-Vec3::Y * span));
                if distance(cursor, xy(i), end) < (view.scale * 0.115).max(10.) {
                    return Some(Hit::Bone(i));
                }
            }
        }
        if let Some(n) = self.selected
            && self.edit_keys_here(p)
        {
            let center = xy(n);
            match self.rig_tools.tool {
                Tool::Rotate if (cursor.distance(center) - RING).abs() <= 5. => {
                    return Some(Hit::Ring(n));
                }
                Tool::Move => {
                    for axis in [Vec3::X, Vec3::Y, Vec3::Z] {
                        let d = axis_vector(view, axis);
                        if d.length() > 0.15
                            && distance(cursor, center, center + axis_length(d)) <= 6.
                        {
                            return Some(Hit::Axis(n, axis));
                        }
                    }
                }
                _ => {}
            }
        }
        joints
            .filter_map(|i| {
                let a = parent(rig, i)?;
                let d = distance(cursor, xy(a), xy(i));
                (d <= 10.).then_some((a, d))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| Hit::Bone(i))
    }

    pub(super) fn rig_input(
        &mut self,
        response: &egui::Response,
        p: &Project,
        rig: &Rig,
        pose: &Pose,
    ) -> Option<Action> {
        let ctx = &response.ctx;
        let view = self.camera.projection(response.rect);
        let left = PointerButton::Primary;
        if self.figure.props.picking {
            ctx.set_cursor_icon(egui::CursorIcon::Crosshair);
            if response.clicked_by(left)
                && let Some(pos) = response.interact_pointer_pos()
            {
                if !self.figure.props.attach(p, rig, pose, &view, pos) {
                    self.error = Some("Click on a visible triangle of the model.".into());
                } else {
                    self.error = None;
                }
                ctx.request_repaint();
            }
            return None;
        }
        let editing = self.editor.draft_action(p, self.selected).is_some();
        if response.clicked_by(left)
            && !editing
            && let Some(pos) = response.interact_pointer_pos()
            && let Some(hit) = self.pick(pos, &view, p, rig, pose)
        {
            self.select_joint(hit.node());
            if !self.editor.in_keys()
                && (self.editor.is_creature() || self.editor.shown_goal(p).is_some())
            {
                self.editor.focus_controller(p, hit.node());
            }
            ctx.request_repaint();
        }
        if response.drag_started()
            && editing
            && response.drag_started_by(left)
            && !ctx.input(|i| i.modifiers.shift)
        {
            self.notice = None;
            self.error = Some("Apply or reset the current preview before dragging.".into());
            self.rig_tools.cancelled = true;
            return None;
        }
        if response.drag_started() {
            self.rig_tools.cancelled = false;
            if response.drag_started_by(left)
                && !self.editing_hitbox()
                && !ctx.input(|i| i.modifiers.shift)
                && let Some(start) = ctx.input(|i| i.pointer.press_origin())
            {
                if let Some((id, goal)) = self.editor.shown_goal(p)
                    && let Some(pole) =
                        near_handle(start, view.point(goal.target), view.point(goal.pole))
                {
                    self.editor.begin_drag(p, id, pole);
                } else if self.figure.enabled
                    && !editing
                    && !p.playing
                    && !p.has_pose_overrides()
                    && p.clip_id.is_some()
                    && let Some(Hit::Joint(node)) = self.pick(start, &view, p, rig, pose)
                    && let Some(chain) = p
                        .content
                        .chains
                        .iter()
                        .find(|c| c.enabled && c.tip_id == node)
                {
                    // Let the same drag select and move another hand or foot.
                    self.select_joint(node);
                    self.editor.select_chain(chain.id);
                    self.editor
                        .grab_tip(p, chain.id, pose.world[node].w_axis.truncate());
                } else if !editing
                    && self.edit_keys_here(p)
                    && let Some(hit) = self.pick(start, &view, p, rig, pose)
                {
                    let tool = self.rig_tools.tool;
                    let node = match hit {
                        Hit::Joint(id) if tool == Tool::Rotate && rig.name != "Roblox-R6.glb" => {
                            parent(rig, id).unwrap_or(id)
                        }
                        _ => hit.node(),
                    };
                    if !matches!(hit, Hit::Ring(_)) && self.editor.focus_controller(p, hit.node()) {
                        self.select_joint(hit.node());
                        self.tools = true;
                        if self.compact {
                            self.hierarchy = false;
                        }
                        if let Some((id, goal)) = self.editor.shown_goal(p)
                            && start.distance(view.point(goal.target)) < 16.
                            && self.editor.begin_drag(p, id, false)
                        {
                            let delta = response.interact_pointer_pos().unwrap_or(start) - start;
                            self.editor.drag_by(
                                p,
                                (view.right * delta.x - view.up * delta.y) / view.scale.max(0.01),
                            );
                        } else {
                            self.rig_tools.cancelled = true;
                            self.notice = Some(
                                "Linked controller selected. Use its handles or settings.".into(),
                            );
                        }
                        ctx.request_repaint();
                        return None;
                    }
                    let matrix = rig.nodes[node]
                        .parent
                        .map_or(Mat4::IDENTITY, |id| pose.world[id]);
                    let to_local = matrix.inverse();
                    if to_local.is_finite() {
                        self.select_joint(node);
                        self.rig_tools.drag = Some(JointDrag {
                            node,
                            stamp: Stamp::new(p),
                            start,
                            pivot: view.point(pose.world[node].w_axis.truncate()),
                            base: pose.authored[node],
                            to_local,
                            tool,
                            axis: match hit {
                                Hit::Axis(_, axis) => Some(axis),
                                _ => None,
                            },
                            edit: None,
                        });
                    }
                }
            }
        }
        if (response.dragged() || response.drag_stopped())
            && ctx.input(|i| i.key_pressed(Key::Escape))
            && (self.rig_tools.drag.take().is_some() || self.editor.dragging())
        {
            self.editor.reset_preview();
            self.rig_tools.cancelled = true;
            ctx.request_repaint();
        }
        if self.rig_tools.cancelled {
            self.rig_tools.cancelled = response.dragged();
            return None;
        }
        if let Some(drag) = &mut self.rig_tools.drag {
            if drag.stamp != Stamp::new(p) || (!response.dragged() && !response.drag_stopped()) {
                self.rig_tools.drag = None;
                self.editor.reset_preview();
                return None;
            }
            if let Some(pos) = response.interact_pointer_pos() {
                let snap = ctx.input(|i| i.modifiers.ctrl);
                let mut edit = drag.calculate(&view, pos, snap);
                let rule = p.rule(drag.node);
                if edit.rotation.is_some()
                    && rule.enabled
                    && let Some(h) = rule.hinge
                {
                    let base = Quat::from_array(drag.base.rotation);
                    let rest = Quat::from_array(rig.nodes[drag.node].rest.rotation);
                    let q = base * Quat::from_axis_angle(rule.direction(h), drag.angle(pos, snap));
                    edit.rotation = Some(rule.constrain(rest, q).to_array());
                }
                self.editor.preview_joint(p, pose, edit);
                drag.edit = Some(edit);
                ctx.request_repaint();
            }
            if response.drag_stopped() {
                let drag = self.rig_tools.drag.take()?;
                let pose = drag.edit?;
                if pose.translation.is_none_or(|v| {
                    Vec3::from_array(v).abs_diff_eq(drag.base.translation.into(), 1e-7)
                }) && pose.rotation.is_none_or(|r| {
                    Quat::from_array(r)
                        .dot(Quat::from_array(drag.base.rotation))
                        .abs()
                        > 1. - 1e-7
                }) {
                    self.editor.reset_preview();
                    return None;
                }
                return Some(Action::Keys(
                    p.clip_id?,
                    KeyOperation::Upsert {
                        time_seconds: p.time,
                        pose,
                    },
                ));
            }
            return None;
        }
        if response.dragged() {
            let delta = if response.drag_started() {
                ctx.input(|i| {
                    i.pointer
                        .press_origin()
                        .zip(i.pointer.interact_pos())
                        .map_or(Vec2::ZERO, |(a, b)| b - a)
                })
            } else {
                ctx.input(|i| i.pointer.delta())
            };
            let world_delta = (view.right * delta.x - view.up * delta.y) / view.scale.max(0.01);
            if self.editor.drag_by(p, world_delta) {
                ctx.request_repaint();
            } else if response.dragged_by(PointerButton::Middle) || ctx.input(|i| i.modifiers.shift)
            {
                self.camera.center -= world_delta;
            } else {
                self.camera.yaw = (self.camera.yaw - delta.x * 0.009).rem_euclid(TAU);
                self.camera.pitch = (self.camera.pitch + delta.y * 0.009).clamp(-1.53, 1.53);
            }
        } else if response.hovered() {
            let scroll = ctx.input(|i| i.smooth_scroll_delta.y);
            if scroll != 0.
                && let Some(pos) = response.hover_pos()
            {
                let offset = pos - view.origin;
                self.camera.zoom = (self.camera.zoom * (scroll * 0.002).exp()).clamp(0.2, 12.);
                let scale = self.camera.projection(response.rect).scale;
                self.camera.center += (view.right * offset.x - view.up * offset.y)
                    * (1. / view.scale.max(0.01) - 1. / scale.max(0.01));
            }
        }
        if response.drag_stopped() {
            if self.editor.dragging() {
                let delta = ctx.input(|i| i.pointer.delta());
                if delta != Vec2::ZERO {
                    self.editor.drag_by(
                        p,
                        (view.right * delta.x - view.up * delta.y) / view.scale.max(0.01),
                    );
                }
            }
            self.editor.finish_drag(p)
        } else {
            None
        }
    }

    fn select_joint(&mut self, node: usize) {
        self.selected = Some(node);
        self.reveal = true;
        self.filter.clear();
    }
    pub(super) fn paint_rig(
        &self,
        response: &egui::Response,
        painter: &egui::Painter,
        view: &Projection,
        p: &Project,
        rig: &Rig,
        pose: &Pose,
    ) {
        let xy = |n: usize| view.point(pose.world[n].w_axis.truncate());
        let hover = response
            .hover_pos()
            .and_then(|pos| self.pick(pos, view, p, rig, pose));
        let hovered = hover.map(Hit::node);
        if hover.is_some() {
            response.ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if !self.rig_tools.hidden {
            if let Some(node) = self.selected
                && node < pose.world.len()
                && !p.playing
            {
                let r = p.rule(node);
                let at = xy(node);
                let rotation = pose.world[node].to_scale_rotation_translation().1;
                for (i, color) in AXES.into_iter().enumerate() {
                    let d = axis_vector(view, rotation * r.direction(i));
                    if d.length_sq() > 0.025 {
                        painter.arrow(at, d * 35., Stroke::new(2_f32, color));
                        painter.text(
                            at + d * 44.,
                            egui::Align2::CENTER_CENTER,
                            ["X", "Y", "Z"][i],
                            egui::FontId::proportional(11.),
                            color,
                        );
                    }
                }
                if let Some(chain) = p.content.chains.iter().find(|c| c.mid_id == node) {
                    if !self
                        .editor
                        .shown_goal(p)
                        .is_some_and(|(id, _)| id == chain.id)
                    {
                        draw_limits(painter, view, pose, chain);
                    }
                } else if r.enabled
                    && let Some(i) = r.hinge
                {
                    let parent = rig.nodes[node].parent.map_or(Quat::IDENTITY, |n| {
                        pose.world[n].to_scale_rotation_translation().1
                    });
                    let rest = parent * Quat::from_array(rig.nodes[node].rest.rotation);
                    let [lo, hi] = r.bounds[i];
                    let arc = (0..=32)
                        .map(|k| {
                            let q = Quat::from_axis_angle(
                                r.direction(i),
                                (lo + (hi - lo) * k as f32 / 32.).to_radians(),
                            );
                            at + axis_vector(view, rest * q * r.direction((i + 1) % 3)) * 42.
                        })
                        .collect();
                    painter.add(egui::Shape::line(arc, Stroke::new(2_f32, GOLD)));
                    tag(
                        painter,
                        at + Vec2::new(-48., 14.),
                        &format!("{lo:.0}…{hi:.0}°"),
                        GOLD,
                    );
                }
            }
            let mut joints: Vec<_> = rig
                .order
                .iter()
                .copied()
                .filter(|&i| rig.nodes[i].joint)
                .collect();
            joints.sort_unstable_by(|a, b| {
                view.forward
                    .dot(pose.world[*a].w_axis.truncate())
                    .total_cmp(&view.forward.dot(pose.world[*b].w_axis.truncate()))
            });
            for &i in &joints {
                if let Some(id) = parent(rig, i) {
                    let color = if Some(id) == hovered {
                        GOLD
                    } else if Some(id) == self.selected {
                        ACCENT
                    } else {
                        Color32::from_rgb(197, 217, 246)
                    };
                    bone(painter, xy(id), xy(i), color);
                }
            }
            for id in joints {
                let point = xy(id);
                let selected = self.selected == Some(id);
                let tint = if Some(id) == hovered {
                    GOLD
                } else if selected {
                    ACCENT
                } else {
                    INK
                };
                let radius = if selected { 6. } else { 4.3 };
                painter.circle(
                    point,
                    radius + 1.2,
                    VIEWPORT,
                    Stroke::new(1.2_f32, VIEWPORT),
                );
                painter.circle(point, radius, VIEWPORT, Stroke::new(1.9_f32, tint));
                if selected {
                    painter.circle_filled(point, 3., tint);
                }
            }
            if let Some(node) = self.selected
                && self.edit_keys_here(p)
            {
                let pivot = xy(node);
                match self.rig_tools.tool {
                    Tool::Rotate => {
                        let color = if matches!(hover, Some(Hit::Ring(_))) {
                            GOLD
                        } else {
                            ACCENT
                        };
                        painter.circle_stroke(
                            pivot,
                            RING,
                            Stroke::new(3.5_f32, VIEWPORT.gamma_multiply(0.73)),
                        );
                        painter.circle_stroke(pivot, RING, Stroke::new(1.4_f32, color));
                        for i in 0..12 {
                            let d = Vec2::angled(TAU * i as f32 / 12.);
                            painter.line_segment(
                                [pivot + d * (RING - 3.), pivot + d * (RING + 2.)],
                                Stroke::new(1.4_f32, color),
                            );
                        }
                        if let Some(drag) = &self.rig_tools.drag
                            && let Some(pos) = response.interact_pointer_pos()
                        {
                            painter.line_segment([pivot, pos], Stroke::new(1.5_f32, GOLD));
                            let angle = drag.angle(pos, response.ctx.input(|i| i.modifiers.ctrl));
                            tag(
                                painter,
                                pivot + Vec2::new(8., RING + 14.),
                                &format!("{:+.1}°", angle.to_degrees()),
                                GOLD,
                            );
                        }
                    }
                    Tool::Move => {
                        for (axis, c) in [Vec3::X, Vec3::Y, Vec3::Z].into_iter().zip(AXES) {
                            let d = axis_vector(view, axis);
                            if d.length() > 0.15 {
                                let delta = axis_length(d);
                                let color = if matches!(hover,Some(Hit::Axis(_,a)) if axis==a) {
                                    GOLD
                                } else {
                                    c
                                };
                                painter.arrow(pivot, delta, Stroke::new(4_f32, VIEWPORT));
                                painter.arrow(pivot, delta, Stroke::new(2.5_f32, color));
                            }
                        }
                    }
                }
            }
            if self.editor.shown_goal(p).is_none()
                && let Some(id) = hovered.or(self.selected)
                && painter.clip_rect().contains(xy(id))
            {
                let name = &rig.nodes[id].name;
                let width = (name.chars().count() as f32 * 7. + 18.).min(240.);
                let dy = if self.edit_keys_here(p) { 58. } else { 24. };
                let offsets = [
                    Vec2::new(21., -dy - 12.),
                    Vec2::new(21., dy - 8.),
                    Vec2::new(-width - 12., -dy - 12.),
                    Vec2::new(-width - 12., dy - 8.),
                ];
                let bounds = painter.clip_rect().shrink(4.);
                let best = offsets
                    .into_iter()
                    .map(|delta| xy(id) + delta)
                    .find(|&pos| {
                        let area = Rect::from_min_size(pos, Vec2::new(width, 24.));
                        bounds.contains_rect(area)
                            && !rig
                                .order
                                .iter()
                                .any(|&n| rig.nodes[n].joint && area.expand(9.).contains(xy(n)))
                    });
                if let Some(pos) = best {
                    tag(
                        painter,
                        pos,
                        name,
                        if hovered.is_some() { GOLD } else { ACCENT },
                    );
                }
            }
        }
        let rect = response.rect;
        let center = rect.right_top() + Vec2::new(-47., 44.);
        if rect.width() > 300. && rect.height() > 210. {
            for ((axis, c), name) in [Vec3::X, Vec3::Y, Vec3::Z]
                .into_iter()
                .zip(AXES)
                .zip(["X", "Y", "Z"])
            {
                let end = center + axis_vector(view, axis) * 28.;
                painter.line_segment([center, end], Stroke::new(1.8_f32, c));
                painter.circle_filled(end, 8., c);
                painter.text(
                    end,
                    egui::Align2::CENTER_CENTER,
                    name,
                    egui::FontId::proportional(11.),
                    VIEWPORT,
                );
            }
        }
        let hint = if self.editing_hitbox() {
            "Щелчок · выбрать кость"
        } else if self.rig_tools.drag.is_some() && self.rig_tools.tool == Tool::Move {
            "Move changes length   /   Esc cancel"
        } else if self.rig_tools.drag.is_some() || self.editor.dragging() {
            if self.figure.enabled {
                "Release to stage   /   I store pose"
            } else {
                "Release to apply   /   Esc cancel"
            }
        } else if self.editor.shown_goal(p).is_some() {
            "Drag target or bend handle"
        } else if self.edit_keys_here(p) && self.rig_tools.tool == Tool::Move {
            "Move changes length   /   Use IK to bend"
        } else if self.edit_keys_here(p) {
            "Drag bone or ring to rotate"
        } else {
            "Drag to orbit   /   Scroll to zoom"
        };
        let hint = if rect.width() > 560. {
            format!("{hint}   ·   RMB orbit    Shift + drag pan    Wheel zoom")
        } else {
            hint.to_owned()
        };
        painter.text(
            rect.left_bottom() + Vec2::new(14., -12.),
            egui::Align2::LEFT_BOTTOM,
            hint,
            egui::FontId::proportional(12.),
            MUTED,
        );
    }
}

fn bone(painter: &egui::Painter, a: Pos2, b: Pos2, tint: Color32) {
    let d = b - a;
    if d.length() < 5. {
        return;
    }
    let width = (d.length() * 0.105).clamp(3., 9.);
    let cross = d.normalized().rot90() * width;
    let shoulder = a + d * 0.24;
    let (l, r) = (shoulder + cross, shoulder - cross);
    for (pts, c) in [
        ([a, l, shoulder], 0.83),
        ([a, r, shoulder], 0.57),
        ([shoulder, l, b], 1.),
        ([shoulder, r, b], 0.68),
    ] {
        painter.add(egui::Shape::convex_polygon(
            pts.to_vec(),
            tint.gamma_multiply(c),
            Stroke::NONE,
        ));
    }
    painter.add(egui::Shape::closed_line(
        vec![a, l, b, r],
        Stroke::new(1.4_f32, VIEWPORT),
    ));
}
pub(super) fn tag(painter: &egui::Painter, pos: Pos2, text: &str, color: Color32) {
    let galley = painter.layout_no_wrap(text.into(), egui::FontId::proportional(12.), color);
    let size = galley.size() + Vec2::new(14., 8.);
    let bounds = painter.clip_rect().shrink(4.);
    let at = pos.min(bounds.max - size).max(bounds.min);
    painter.rect_filled(Rect::from_min_size(at, size), 4., VIEWPORT);
    painter.galley(at + Vec2::new(7., 4.), galley, color);
}
fn axis_length(d: Vec2) -> Vec2 {
    d.normalized() * d.length().mul_add(42., 22.)
}

impl JointDrag {
    fn angle(&self, pos: Pos2, snap: bool) -> f32 {
        let a = self.start - self.pivot;
        let b = pos - self.pivot;
        let raw = if a.length() < 8. {
            (pos.x - self.start.x) * 0.015
        } else {
            (a.y * b.x - a.x * b.y).atan2(a.dot(b))
        };
        if snap {
            (raw / (TAU / 24.)).round() * (TAU / 24.)
        } else {
            raw
        }
    }
    fn calculate(&self, view: &Projection, pos: Pos2, snap: bool) -> PoseEdit {
        let mut edit = PoseEdit {
            node_id: self.node,
            translation: None,
            rotation: None,
            scale: None,
        };
        match self.tool {
            Tool::Rotate => {
                let axis = self.to_local.transform_vector3(view.forward).normalize();
                let sign = self.to_local.determinant().signum();
                let turn = Quat::from_axis_angle(axis, sign * self.angle(pos, snap));
                edit.rotation = Some(
                    (turn * Quat::from_array(self.base.rotation))
                        .normalize()
                        .to_array(),
                );
            }
            Tool::Move => {
                let d = (pos - self.start) / view.scale.max(0.01);
                let mut offset = if let Some(axis) = self.axis {
                    let projected = axis_vector(view, axis);
                    axis * d.dot(projected) / projected.length_sq().max(0.001)
                } else {
                    view.right * d.x - view.up * d.y
                };
                if snap {
                    offset = (offset * 10.).round() * 0.1;
                }
                let local = Vec3::from_array(self.base.translation)
                    + self.to_local.transform_vector3(offset);
                edit.translation = Some(local.to_array());
            }
        }
        edit
    }
}
