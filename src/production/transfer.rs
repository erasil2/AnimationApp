use super::*;
use crate::{core::Rig, props::Mount};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Transfer {
    pub target: String,
    pub mirror: bool,
    pub speed: f32,
    pub amplitude: f32,
    pub travel_scale: f32,
    pub fps: u32,
    pub copy_props: bool,
    pub mapping: Vec<[usize; 2]>,
}
impl Default for Transfer {
    fn default() -> Self {
        Self {
            target: "current".into(),
            mirror: false,
            speed: 1.,
            amplitude: 1.,
            travel_scale: 1.,
            fps: 60,
            copy_props: true,
            mapping: vec![],
        }
    }
}
#[derive(Serialize)]
pub struct Mapping {
    pub pairs: Vec<[usize; 2]>,
    pub missing_source: Vec<usize>,
    pub unmapped_target: Vec<usize>,
    pub source_names: Vec<(usize, String)>,
    pub target_names: Vec<(usize, String)>,
}
fn names(r: &Rig) -> Vec<(usize, String)> {
    r.nodes
        .iter()
        .enumerate()
        .filter(|(_, n)| n.joint)
        .map(|(i, n)| (i, n.name.clone()))
        .collect()
}
fn flip(name: &str) -> String {
    for (a, b) in [("Left", "Right"), ("Right", "Left")] {
        if let Some(s) = name.strip_prefix(a) {
            return format!("{b}{s}");
        }
    }
    for (a, b) in [
        (".L", ".R"),
        (".R", ".L"),
        ("_L", "_R"),
        ("_R", "_L"),
        ("-L", "-R"),
        ("-R", "-L"),
    ] {
        if let Some(s) = name.strip_suffix(a) {
            return format!("{s}{b}");
        }
    }
    name.into()
}
fn alias(name: &str) -> String {
    match name {
        "Torso" => "UpperTorso",
        "UpperTorso" => "Torso",
        "Left Arm" => "LeftUpperArm",
        "Right Arm" => "RightUpperArm",
        "Left Leg" => "LeftUpperLeg",
        "Right Leg" => "RightUpperLeg",
        "LeftUpperArm" => "Left Arm",
        "RightUpperArm" => "Right Arm",
        "LeftUpperLeg" => "Left Leg",
        "RightUpperLeg" => "Right Leg",
        _ => name,
    }
    .into()
}
fn alternate(name: &str) -> String {
    for (a, b) in [
        ("HumanoidRootPart", "Root"),
        ("UpperTorso", "Spine"),
        ("LeftUpperArm", "UpperArm.L"),
        ("RightUpperArm", "UpperArm.R"),
        ("LeftLowerArm", "Forearm.L"),
        ("RightLowerArm", "Forearm.R"),
        ("LeftHand", "Hand.L"),
        ("RightHand", "Hand.R"),
        ("LeftUpperLeg", "Thigh.L"),
        ("RightUpperLeg", "Thigh.R"),
        ("LeftLowerLeg", "Shin.L"),
        ("RightLowerLeg", "Shin.R"),
        ("LeftFoot", "Foot.L"),
        ("RightFoot", "Foot.R"),
    ] {
        if name == a {
            return b.into();
        }
        if name == b {
            return a.into();
        }
    }
    name.into()
}
fn rotation(v: LocalTransform) -> Quat {
    Quat::from_array(v.rotation).normalize()
}
fn rest(r: &Rig) -> Vec<Quat> {
    let mut basis = vec![Quat::IDENTITY; r.nodes.len()];
    for &i in &r.order {
        let n = &r.nodes[i];
        basis[i] = (n.parent.map_or(Quat::IDENTITY, |j| basis[j]) * rotation(n.rest)).normalize();
    }
    basis
}
fn node(r: &Rig, name: &str) -> Option<usize> {
    r.nodes.iter().position(|n| n.joint && n.name == name)
}
impl Transfer {
    pub fn target_project(&self, p: &Project) -> Result<Project> {
        let mut dst = Project::default();
        match self.target.as_str() {
            "current" => return Ok(p.scratch()),
            "R6" | "R15" => crate::avatar::create_avatar(&mut dst, self.target == "R15")?,
            path => {
                let path = Path::new(path);
                ensure!(
                    path.is_absolute(),
                    "Use R6, R15, current or an absolute project/GLB path"
                );
                let (rig, saved) = crate::project_file::open(path)?;
                dst.load(rig, saved, path);
            }
        }
        Ok(dst)
    }
    pub fn resolve(&self, src: &Rig, dst: &Rig) -> Result<Mapping> {
        let source_names = names(src);
        let target_names = names(dst);
        let mut used = BTreeSet::new();
        let mut by_dest = BTreeMap::new();
        for &[i, j] in &self.mapping {
            ensure!(
                src.nodes.get(i).is_some_and(|n| n.joint)
                    && dst.nodes.get(j).is_some_and(|n| n.joint)
                    && used.insert(i)
                    && by_dest.insert(j, i).is_none(),
                "Use valid one-to-one source and destination IDs"
            );
        }
        let mut index = BTreeMap::new();
        for (j, n) in &target_names {
            index
                .entry(n.clone())
                .and_modify(|v| *v = None)
                .or_insert(Some(*j));
        }
        for (i, n) in &source_names {
            if used.contains(i) {
                continue;
            }
            let k = if self.mirror { flip(n) } else { n.clone() };
            let j = if self.target == "current" && k == *n {
                Some(*i)
            } else {
                index
                    .get(&k)
                    .or_else(|| index.get(&alias(&k)))
                    .or_else(|| index.get(&alternate(&k)))
                    .copied()
                    .flatten()
            };
            if let Some(j) = j
                && !by_dest.contains_key(&j)
            {
                by_dest.insert(j, *i);
                used.insert(*i);
            }
        }
        let missing_source = source_names
            .iter()
            .filter_map(|(i, _)| (!used.contains(i)).then_some(*i))
            .collect();
        let unmapped_target = target_names
            .iter()
            .filter_map(|(j, _)| (!by_dest.contains_key(j)).then_some(*j))
            .collect();
        let pairs = by_dest.into_iter().map(|(j, i)| [i, j]).collect();
        Ok(Mapping {
            pairs,
            missing_source,
            unmapped_target,
            source_names,
            target_names,
        })
    }
    fn vector(&self, v: Vec3) -> Vec3 {
        if self.mirror {
            Vec3::new(-v.x, v.y, v.z)
        } else {
            v
        }
    }
    fn reflected(&self, q: Quat) -> Quat {
        if self.mirror {
            Quat::from_xyzw(q.x, -q.y, -q.z, q.w)
        } else {
            q
        }
    }
    pub fn build(&self, p: &Project) -> Result<(Project, Mapping)> {
        ensure!(
            (0.05..=8.).contains(&self.speed)
                && (0.0..=2.).contains(&self.amplitude)
                && (0.0..=10.).contains(&self.travel_scale),
            "Invalid speed, amplitude or root multiplier"
        );
        let src = p.rig()?;
        let dst_project = self.target_project(p)?;
        let dst = dst_project.rig()?;
        let map = self.resolve(src, dst)?;
        ensure!(
            !map.pairs.is_empty(),
            "No matching bones. Provide an explicit mapping"
        );
        let mut ids = vec![None; dst.nodes.len()];
        let mut reverse = vec![None; src.nodes.len()];
        for &[i, j] in &map.pairs {
            ids[j] = Some(i);
            reverse[i] = Some(j);
        }
        let source_basis = rest(src);
        let target_basis = rest(dst);
        let mut roots = vec![false; src.nodes.len()];
        for &i in &src.order {
            roots[i] = src.nodes[i].joint;
            let mut parent = src.nodes[i].parent;
            while let Some(k) = parent {
                if src.nodes[k].joint {
                    roots[i] = false;
                    break;
                }
                parent = src.nodes[k].parent;
            }
        }
        let mut attack = p.attack().cloned();
        let mut landmarks = vec![];
        let d = p.duration() / self.speed;
        if let Some(a) = &mut attack {
            for t in [
                &mut a.start,
                &mut a.active_start,
                &mut a.active_end,
                &mut a.end,
            ]
            .into_iter()
            .chain(a.extra_windows.iter_mut().flatten())
            .chain(a.events.iter_mut().map(|e| &mut e.time_seconds))
            {
                *t /= self.speed;
                landmarks.push(*t);
            }
        }
        let times = grid(d, self.fps, &landmarks)?;
        let mut out = render(
            &dst_project,
            if self.mirror { "Mirror" } else { "Variant" },
            &times,
            |time| {
                let pose = p.pose(p.clip_id, (time * self.speed).min(p.duration()))?;
                let mut world = vec![Quat::IDENTITY; src.nodes.len()];
                for &i in &src.order {
                    world[i] = (src.nodes[i].parent.map_or(Quat::IDENTITY, |k| world[k])
                        * rotation(pose.local[i]))
                    .normalize();
                }
                let mut local: Vec<_> = dst.nodes.iter().map(|n| n.rest).collect();
                let mut solved = vec![Quat::IDENTITY; dst.nodes.len()];
                for &j in &dst.order {
                    let n = &dst.nodes[j];
                    let parent = n.parent.map_or(Quat::IDENTITY, |k| solved[k]);
                    if let Some(i) = ids[j] {
                        let mut delta = world[i] * source_basis[i].inverse();
                        // R6 has a rigid arm. Aim its long axis at the animated wrist.
                        if n.name.ends_with(" Arm")
                            && let Some(side) = src.nodes[i].name.strip_suffix("UpperArm")
                            && let Some(tip) = node(src, &format!("{side}Hand"))
                        {
                            let dir = (pose.world[tip].w_axis - pose.world[i].w_axis)
                                .truncate()
                                .normalize_or_zero();
                            if dir.length_squared() > 0.9 {
                                delta =
                                    Quat::from_rotation_arc((delta * Vec3::NEG_Y).normalize(), dir)
                                        * delta;
                            }
                        }
                        let desired = parent.inverse() * self.reflected(delta) * target_basis[j];
                        let q = rotation(n.rest);
                        let mut r = desired.normalize();
                        if let Some(rule) = dst_project.content.rules.get(&j).filter(|v| v.enabled)
                        {
                            r = rule.constrain(q, r);
                        }
                        local[j].rotation = r.to_array();
                        if self.target == "current"
                            || roots[i]
                            || (src.nodes[i].name == n.name
                                && src.nodes[i].parent.is_some_and(|k| reverse[k] == n.parent))
                        {
                            let parent_basis = src.nodes[i]
                                .parent
                                .map_or(Quat::IDENTITY, |k| source_basis[k]);
                            let target_parent =
                                n.parent.map_or(Quat::IDENTITY, |k| target_basis[k]);
                            let v = Vec3::from(pose.local[i].translation)
                                - Vec3::from(src.nodes[i].rest.translation);
                            let scale = if roots[i] {
                                self.travel_scale
                            } else {
                                self.amplitude
                            };
                            local[j].translation = (Vec3::from(n.rest.translation)
                                + target_parent.inverse() * self.vector(parent_basis * v) * scale)
                                .into();
                            if self.target == "current" {
                                local[j].scale = pose.local[i].scale;
                            }
                        }
                    } else if self.target == "current" && !n.joint {
                        local[j] = pose.local[j];
                    }
                    solved[j] = (parent * rotation(local[j])).normalize();
                }
                // Scale relative rotations only once, after resolving parent space.
                if self.amplitude != 1. {
                    for &[_, j] in &map.pairs {
                        let q = rotation(dst.nodes[j].rest);
                        let mut v = q.slerp(rotation(local[j]), self.amplitude).normalize();
                        if let Some(rule) = dst_project.content.rules.get(&j).filter(|v| v.enabled)
                        {
                            v = rule.constrain(q, v);
                        }
                        local[j].rotation = v.to_array();
                    }
                }
                Ok(local)
            },
        )?;

        out.content.props.clear();
        if self.copy_props {
            let moment = attack.as_ref().map_or(0., |a| {
                a.events
                    .iter()
                    .find(|e| e.name.eq_ignore_ascii_case("impact"))
                    .map_or((a.active_start + a.active_end) * 0.5, |e| e.time_seconds)
            });
            let from = p.pose(p.clip_id, (moment * self.speed).min(p.duration()))?;
            let to = out.pose(Some(0), moment)?;
            for (prop_id, item) in p.content.props.iter().enumerate() {
                let mut prop = item.clone();
                match item.mount {
                    Mount::Surface { .. } => ensure!(
                        self.target == "current" && !self.mirror,
                        "Reattach surface props on the target, or set copy_props:false"
                    ),
                    Mount::Node(i) => {
                        let source_name = &src.nodes[i].name;
                        let hand = source_name
                            .strip_suffix("Hand")
                            .and_then(|side| node(src, &format!("{side}UpperArm")))
                            .and_then(|j| reverse[j]);
                        let mut j = reverse[i].or(hand).context(
                            "Missing prop attachment mapping. Map the socket or disable copy_props",
                        )?;
                        let rigid =
                            dst.nodes[j].name.ends_with(" Arm") && source_name.ends_with("Hand");
                        let back = source_name.ends_with(" Arm")
                            && dst.nodes[j].name.ends_with("UpperArm");
                        if back
                            && let Some(side) = dst.nodes[j].name.strip_suffix("UpperArm")
                            && let Some(tip) = node(dst, &format!("{side}Hand"))
                        {
                            j = tip;
                        }
                        prop.mount = Mount::Node(j);
                        let mut offset = self.vector(item.offset.into());
                        if rigid {
                            offset.y -= 0.60;
                        }
                        if back {
                            offset.y += 0.60;
                        }
                        prop.offset = offset.into();
                        if rigid || back || self.target != "current" || self.mirror {
                            let source = item
                                .matrix(src, &from)
                                .to_scale_rotation_translation()
                                .1
                                .normalize();
                            let target = to.world[j].to_scale_rotation_translation().1.normalize();
                            // With a rigid arm the wrist is lost. Keep the grip fixed and
                            // match the original mid-blade direction at the reference pose.
                            let mut oriented = self.reflected(source);
                            if (rigid || back)
                                && let Some(a) =
                                    attack.as_ref().filter(|a| a.prop_id == Some(prop_id))
                            {
                                let along = a.guard_m.lerp(a.tip_m, 0.78);
                                let point =
                                    self.vector(item.matrix(src, &from).transform_point3(along));
                                let grip = to.world[j].transform_point3(offset);
                                let dir = (point - grip).normalize_or_zero();
                                if dir.length_squared() > 0.9 && along.length_squared() > 1e-8 {
                                    oriented = Quat::from_rotation_arc(
                                        (oriented * along).normalize(),
                                        dir,
                                    ) * oriented;
                                }
                            }
                            let (x, y, z) = (target.inverse() * oriented)
                                .normalize()
                                .to_euler(glam::EulerRot::XYZ);
                            prop.degrees = [x, y, z].map(f32::to_degrees);
                        }
                    }
                }
                out.content.props.push(prop);
            }
        }
        if let Some(mut a) = attack {
            if !self.copy_props {
                a.prop_id = None;
            }
            for v in &mut a.targets {
                v.center_m = self.vector(v.center_m);
                if let Some(i) = v.node_id {
                    v.node_id = Some(reverse[i].context("Missing combat target mapping")?);
                }
            }
            out.content.attacks.insert(0, a);
        }
        if let Some(original) = p.clip_id.and_then(|i| p.content.sequences.get(&i)) {
            let mut seq = original.clone();
            seq.plan.root_id = reverse[seq.plan.root_id].context("Map the montage root")?;
            for s in &mut seq.sections {
                s.start /= self.speed;
                s.end /= self.speed;
                s.blend_seconds /= self.speed;
                for t in s.combo.iter_mut().chain(s.cancel.iter_mut()).flatten() {
                    *t /= self.speed;
                }
            }
            for k in &mut seq.trajectory {
                k.time_seconds /= self.speed;
                k.translation_m = self.vector(k.translation_m) * self.travel_scale;
                k.yaw_deg *= if self.mirror {
                    -self.amplitude
                } else {
                    self.amplitude
                };
            }
            out.content.sequences.insert(0, seq);
        }
        out.content.validate(dst)?;
        Ok((out, map))
    }
}
