use std::{collections::BTreeMap, sync::Arc};

use anyhow::{Context, Result, ensure};
use glam::{Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};

use crate::{
    core::{Clip, LocalTransform, Pose, Rig},
    keys::{TIME_EPSILON, valid_time},
};

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Values {
    Tentacle { target: Vec3, guide: Vec3 },
    Tail { bend_degrees: f32 },
    Claw { opening: f32 },
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Hinge {
    pub axis: Vec3,
    pub closed_degrees: f32,
    pub open_degrees: f32,
}

impl Hinge {
    fn normalize(&mut self) {
        self.axis = self.axis.normalize_or_zero();
    }

    fn validate(&self) -> Result<()> {
        validate_axis(self.axis)?;
        ensure!(
            (-180.0..=180.0).contains(&self.closed_degrees)
                && (-180.0..=180.0).contains(&self.open_degrees),
            "Claw angles must be between -180 and 180 degrees"
        );
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Preset {
    Tentacle {
        root_id: usize,
        tip_id: usize,
        max_joint_bend_degrees: f32,
    },
    Tail {
        root_id: usize,
        tip_id: usize,
        axis: Vec3,
        max_bend_degrees: f32,
    },
    Claw {
        left_id: usize,
        right_id: usize,
        left: Hinge,
        right: Hinge,
    },
}

impl Preset {
    pub fn kind(self) -> &'static str {
        match self {
            Self::Tentacle { .. } => "tentacle",
            Self::Tail { .. } => "tail",
            Self::Claw { .. } => "claw",
        }
    }

    fn normalized(mut self) -> Self {
        match &mut self {
            Self::Tail { axis, .. } => *axis = axis.normalize_or_zero(),
            Self::Claw { left, right, .. } => {
                left.normalize();
                right.normalize();
            }
            Self::Tentacle { .. } => {}
        }
        self
    }

    fn joints(self, rig: &Rig) -> Result<Vec<usize>> {
        match self {
            Self::Tentacle {
                root_id,
                tip_id,
                max_joint_bend_degrees,
            } => {
                validate_bend(max_joint_bend_degrees)?;
                let nodes = path(rig, root_id, tip_id)?;
                ensure!(nodes.len() >= 3, "A tentacle needs at least two links");
                Ok(nodes)
            }
            Self::Tail {
                root_id,
                tip_id,
                axis,
                max_bend_degrees,
            } => {
                validate_axis(axis)?;
                validate_bend(max_bend_degrees)?;
                path(rig, root_id, tip_id)
            }
            Self::Claw {
                left_id,
                right_id,
                left,
                right,
            } => {
                left.validate()?;
                right.validate()?;
                let lp = joint_parent(rig, left_id)?;
                let rp = joint_parent(rig, right_id)?;
                ensure!(
                    left_id != right_id && lp.is_some() && lp == rp,
                    "Claw branches must be distinct joints with a common parent"
                );
                Ok(vec![left_id, right_id])
            }
        }
    }

    pub(crate) fn validate_values(self, values: Values) -> Result<()> {
        match (self, values) {
            (Self::Tentacle { .. }, Values::Tentacle { target, guide }) => {
                ensure!(
                    target.is_finite() && guide.is_finite(),
                    "Tentacle target and guide must be finite"
                );
            }
            (
                Self::Tail {
                    max_bend_degrees, ..
                },
                Values::Tail { bend_degrees },
            ) => {
                ensure!(
                    (-max_bend_degrees..=max_bend_degrees).contains(&bend_degrees),
                    "Tail bend must be between -{max_bend_degrees} and {max_bend_degrees} degrees"
                );
            }
            (Self::Claw { .. }, Values::Claw { opening }) => {
                ensure!(
                    (0.0..=1.0).contains(&opening),
                    "Claw opening must be between 0 and 1"
                );
            }
            _ => anyhow::bail!("Values must match the {} preset", self.kind()),
        }
        Ok(())
    }
}

fn validate_axis(axis: Vec3) -> Result<()> {
    ensure!(
        (axis.length_squared() - 1.0).abs() < 0.001,
        "Axis must be a finite, nonzero direction"
    );
    Ok(())
}

fn validate_bend(degrees: f32) -> Result<()> {
    ensure!(
        (0.0..=180.0).contains(&degrees),
        "Bend limit must be between 0 and 180 degrees"
    );
    Ok(())
}

fn joint_parent(rig: &Rig, node_id: usize) -> Result<Option<usize>> {
    Ok(rig
        .nodes
        .get(node_id)
        .filter(|node| node.joint)
        .with_context(|| format!("Node {node_id} is not a joint"))?
        .parent)
}

pub fn path(rig: &Rig, root: usize, tip: usize) -> Result<Vec<usize>> {
    ensure!(root != tip, "Select a base joint and a different tip joint");
    let mut nodes = vec![tip];
    let mut current = tip;
    while current != root {
        current =
            joint_parent(rig, current)?.context("The base joint is not an ancestor of the tip")?;
        nodes.push(current);
    }
    joint_parent(rig, root)?;
    nodes.reverse();
    Ok(nodes)
}

#[derive(Clone, Copy, Deserialize, Serialize)]
pub struct ControlKey {
    pub time_seconds: f32,
    pub values: Values,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Controller {
    pub id: u64,
    pub name: String,
    pub preset: Preset,
    pub enabled: bool,
    pub values: Values,
    pub keys: BTreeMap<usize, Vec<ControlKey>>,
    joints: Vec<usize>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum Edit {
    Set {
        values: Values,
    },
    UpsertKey {
        clip_id: usize,
        time_seconds: f32,
        values: Values,
    },
    MoveKey {
        clip_id: usize,
        time_seconds: f32,
        to_seconds: f32,
    },
    DeleteKey {
        clip_id: usize,
        time_seconds: f32,
    },
    Configure {
        preset: Preset,
        enabled: bool,
    },
    Remove,
}

impl Controller {
    pub fn new(id: u64, name: String, preset: Preset, rig: &Rig, pose: &Pose) -> Result<Self> {
        ensure!(!name.trim().is_empty(), "Enter a controller name");
        let preset = preset.normalized();
        let joints = preset.joints(rig)?;
        let values = match preset {
            Preset::Tentacle { tip_id, .. } => Values::Tentacle {
                target: pose.world[tip_id].w_axis.truncate(),
                guide: pose.world[joints[joints.len() / 2]].w_axis.truncate(),
            },
            Preset::Tail { .. } => Values::Tail { bend_degrees: 0.0 },
            Preset::Claw { .. } => Values::Claw { opening: 0.0 },
        };
        Ok(Self {
            id,
            name,
            preset,
            enabled: true,
            values,
            keys: BTreeMap::new(),
            joints,
        })
    }

    pub fn joints(&self) -> &[usize] {
        &self.joints
    }

    pub fn validate(&self, rig: &Rig, clips: &[Arc<Clip>]) -> Result<()> {
        ensure!(!self.name.trim().is_empty(), "Controller name is required");
        ensure!(
            self.joints == self.preset.joints(rig)?,
            "Stored controller joints do not match its preset"
        );
        self.preset.validate_values(self.values)?;
        for (&clip_id, keys) in &self.keys {
            let duration = clips
                .get(clip_id)
                .context("Unknown clip in controller keys")?
                .duration;
            ensure!(
                keys.windows(2)
                    .all(|pair| pair[0].time_seconds < pair[1].time_seconds),
                "Controller keys must have increasing times"
            );
            for key in keys {
                ensure!(
                    (0.0..=duration).contains(&key.time_seconds),
                    "Controller key lies outside its clip"
                );
                self.preset.validate_values(key.values)?;
            }
        }
        Ok(())
    }

    pub fn sample(&self, clip: Option<usize>, time: f32) -> Values {
        let Some(keys) = clip
            .and_then(|id| self.keys.get(&id))
            .filter(|keys| !keys.is_empty())
        else {
            return self.values;
        };
        let right = keys.partition_point(|key| key.time_seconds <= time);
        let Some(previous) = right.checked_sub(1).and_then(|i| keys.get(i)) else {
            return keys[0].values;
        };
        let Some(next) = keys.get(right) else {
            return previous.values;
        };
        let t = (time - previous.time_seconds) / (next.time_seconds - previous.time_seconds);
        Self::between(previous.values, next.values, t)
    }

    pub(crate) fn between(a: Values, b: Values, t: f32) -> Values {
        match (a, b) {
            (
                Values::Tentacle {
                    target: a,
                    guide: p,
                },
                Values::Tentacle {
                    target: b,
                    guide: q,
                },
            ) => Values::Tentacle {
                target: a.lerp(b, t),
                guide: p.lerp(q, t),
            },
            (Values::Tail { bend_degrees: a }, Values::Tail { bend_degrees: b }) => Values::Tail {
                bend_degrees: lerp(a, b, t),
            },
            (Values::Claw { opening: a }, Values::Claw { opening: b }) => Values::Claw {
                opening: lerp(a, b, t),
            },
            _ => unreachable!("Controller keys are validated when loaded or edited"),
        }
    }

    pub fn edit(&mut self, rig: &Rig, clips: &mut [Arc<Clip>], edit: Edit) -> Result<()> {
        match edit {
            Edit::Set { values } => self.values = values,
            Edit::Configure { preset, enabled } => {
                let preset = preset.normalized();
                ensure!(
                    preset.kind() == self.preset.kind(),
                    "A controller's preset type is fixed"
                );
                self.joints = preset.joints(rig)?;
                self.preset = preset;
                self.enabled = enabled;
            }
            Edit::UpsertKey {
                clip_id,
                time_seconds,
                values,
            } => {
                extend_clip(clips, clip_id, time_seconds)?;
                let keys = self.keys.entry(clip_id).or_default();
                if let Some(index) = find_key(keys, time_seconds) {
                    keys[index].values = values;
                } else {
                    let index = keys.partition_point(|key| key.time_seconds < time_seconds);
                    keys.insert(
                        index,
                        ControlKey {
                            time_seconds,
                            values,
                        },
                    );
                }
            }
            Edit::MoveKey {
                clip_id,
                time_seconds,
                to_seconds,
            } => {
                valid_time(time_seconds)?;
                extend_clip(clips, clip_id, to_seconds)?;
                let keys = self
                    .keys
                    .get_mut(&clip_id)
                    .context("No controller keys in this clip")?;
                let from =
                    find_key(keys, time_seconds).context("No controller key at this time")?;
                if let Some(other) = find_key(keys, to_seconds) {
                    ensure!(
                        other == from,
                        "Another controller key exists at {to_seconds} seconds"
                    );
                } else {
                    let key = keys.remove(from);
                    let index = keys.partition_point(|key| key.time_seconds < to_seconds);
                    keys.insert(
                        index,
                        ControlKey {
                            time_seconds: to_seconds,
                            ..key
                        },
                    );
                }
            }
            Edit::DeleteKey {
                clip_id,
                time_seconds,
            } => {
                valid_time(time_seconds)?;
                let keys = self
                    .keys
                    .get_mut(&clip_id)
                    .context("No controller keys in this clip")?;
                let index =
                    find_key(keys, time_seconds).context("No controller key at this time")?;
                keys.remove(index);
            }
            Edit::Remove => unreachable!("Project handles controller removal"),
        }
        self.validate(rig, clips)
    }

    pub fn solve(
        &self,
        rig: &Rig,
        local: &mut [LocalTransform],
        world: &[Mat4],
        values: Values,
    ) -> Result<()> {
        self.preset.validate_values(values)?;
        match (self.preset, values) {
            (Preset::Tail { axis, .. }, Values::Tail { bend_degrees }) => {
                let per_joint = bend_degrees.to_radians() / (self.joints.len() - 1) as f32;
                for &joint in self.rotating_joints() {
                    rotate(&mut local[joint], axis, per_joint);
                }
            }
            (
                Preset::Claw {
                    left_id,
                    right_id,
                    left,
                    right,
                },
                Values::Claw { opening },
            ) => {
                for (id, hinge) in [(left_id, left), (right_id, right)] {
                    let angle =
                        lerp(hinge.closed_degrees, hinge.open_degrees, opening).to_radians();
                    rotate(&mut local[id], hinge.axis, angle);
                }
            }
            (
                Preset::Tentacle {
                    root_id,
                    max_joint_bend_degrees,
                    ..
                },
                Values::Tentacle { target, guide },
            ) => {
                let inverse = rig.nodes[root_id]
                    .parent
                    .map_or(Mat4::IDENTITY, |id| world[id])
                    .inverse();
                ensure!(inverse.is_finite(), "Tentacle parent transform is singular");
                let mut solve = Tentacle::new(
                    &self.joints,
                    rig,
                    local,
                    max_joint_bend_degrees.to_radians(),
                )?;
                solve.aim(
                    inverse.transform_point3(target),
                    inverse.transform_point3(guide),
                )?;
                for (index, &joint) in self.rotating_joints().iter().enumerate() {
                    local[joint].rotation = solve.rotations[index].to_array();
                }
            }
            _ => unreachable!("Controller values match its preset"),
        }
        Ok(())
    }

    pub fn rotating_joints(&self) -> &[usize] {
        if matches!(self.preset, Preset::Claw { .. }) {
            &self.joints
        } else {
            &self.joints[..self.joints.len() - 1]
        }
    }
}

fn find_key(keys: &[ControlKey], time: f32) -> Option<usize> {
    keys.iter()
        .position(|key| (key.time_seconds - time).abs() <= TIME_EPSILON)
}

fn extend_clip(clips: &mut [Arc<Clip>], id: usize, time: f32) -> Result<()> {
    valid_time(time)?;
    let clip = clips.get_mut(id).context("Unknown clip")?;
    if time > clip.duration {
        Arc::make_mut(clip).duration = time;
    }
    Ok(())
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a * (1.0 - t) + b * t
}

fn rotate(transform: &mut LocalTransform, axis: Vec3, angle: f32) {
    let current = Quat::from_array(transform.rotation).normalize();
    transform.rotation = (current * Quat::from_axis_angle(axis, angle))
        .normalize()
        .to_array();
}

#[derive(Serialize)]
pub struct Status {
    pub controller_id: u64,
    pub values: Values,
    pub status: &'static str,
    pub achieved_position: Option<Vec3>,
    pub residual_meters: Option<f32>,
    pub detail: Option<String>,
}

struct Tentacle {
    rotations: Vec<Quat>,
    reference: Vec<Quat>,
    orientation: Vec<Quat>,
    positions: Vec<Vec3>,
    offsets: Vec<Vec3>,
    max_angle: f32,
}

impl Tentacle {
    fn new(joints: &[usize], rig: &Rig, local: &[LocalTransform], max_angle: f32) -> Result<Self> {
        let mut scale = 1.0;
        let mut offsets = Vec::with_capacity(joints.len());
        let mut reference = Vec::with_capacity(joints.len());
        let mut rotations = Vec::with_capacity(joints.len());
        for (index, &joint) in joints.iter().enumerate() {
            let [x, y, z] = local[joint].scale;
            let translation = Vec3::from_array(local[joint].translation) * scale;
            ensure!(
                translation.is_finite() && (index == 0 || translation.length() > 1e-6),
                "Tentacle links must have nonzero length"
            );
            offsets.push(translation);
            let rest = Quat::from_array(rig.nodes[joint].rest.rotation).normalize();
            let authored = Quat::from_array(local[joint].rotation).normalize();
            reference.push(rest);
            rotations.push(if index + 1 < joints.len() {
                limit(rest, authored, max_angle)
            } else {
                authored
            });
            if index + 1 < joints.len() {
                ensure!(
                    x > 1e-6 && (x - y).abs() <= x * 0.0001 && (x - z).abs() <= x * 0.0001,
                    "Tentacle links require positive uniform scale"
                );
                scale *= x;
            }
        }
        let mut chain = Self {
            rotations,
            reference,
            orientation: vec![Quat::IDENTITY; joints.len()],
            positions: vec![Vec3::ZERO; joints.len()],
            offsets,
            max_angle,
        };
        chain.rebuild(0);
        Ok(chain)
    }

    fn rebuild(&mut self, start: usize) {
        for i in start..self.rotations.len() {
            if i == 0 {
                self.positions[0] = self.offsets[0];
                self.orientation[0] = self.rotations[0];
            } else {
                self.positions[i] =
                    self.positions[i - 1] + self.orientation[i - 1] * self.offsets[i];
                self.orientation[i] = (self.orientation[i - 1] * self.rotations[i]).normalize();
            }
        }
    }

    fn turn(&mut self, joint: usize, delta: Quat) {
        let parent = if joint == 0 {
            Quat::IDENTITY
        } else {
            self.orientation[joint - 1]
        };
        let rotation = (parent.inverse() * delta * self.orientation[joint]).normalize();
        self.rotations[joint] = limit(self.reference[joint], rotation, self.max_angle);
        self.rebuild(joint);
    }

    fn aim(&mut self, target: Vec3, guide: Vec3) -> Result<()> {
        let end = self.positions.len() - 1;
        let mid = self.positions.len() / 2;
        let start = self.positions[0];
        let distance = (target - start).length();
        let length: f32 = self.offsets[1..].iter().map(|offset| offset.length()).sum();
        ensure!(
            target.is_finite() && guide.is_finite() && distance.is_finite() && length.is_finite(),
            "Tentacle targets or chain lengths overflow"
        );
        let tolerance = (length * 0.0001).clamp(0.000001, 0.0005);
        if distance >= length - tolerance && distance > 1e-6 {
            let ray = (target - start) / distance;
            for joint in 0..end {
                let segment = (self.positions[joint + 1] - self.positions[joint]).normalize();
                self.turn(joint, Quat::from_rotation_arc(segment, ray));
            }
            return Ok(());
        }
        if self.positions[mid].distance(guide) > tolerance {
            for _ in 0..4 {
                self.pass(mid, guide, 0.55);
            }
        }
        let line = (self.positions[end] - start).normalize_or_zero();
        let wanted = (target - start).normalize_or_zero();
        let guide_offset = guide - start - line * (guide - start).dot(line);
        let straight = self.positions[1..end].iter().all(|point| {
            let relative = *point - start;
            relative.cross(line).length() <= tolerance
        });
        if straight
            && line != Vec3::ZERO
            && (line.cross(wanted).length() < 1e-4 || wanted == Vec3::ZERO)
        {
            let side = guide_offset
                .try_normalize()
                .unwrap_or_else(|| line.any_orthonormal_vector());
            let axis = line.cross(side).normalize();
            self.turn(0, Quat::from_axis_angle(axis, 0.12));
            self.turn(end - 1, Quat::from_axis_angle(axis, -0.24));
        }
        let mut best = self.rotations.clone();
        let mut best_error = self.positions[end].distance_squared(target);
        for _ in 0..72 {
            if best_error <= tolerance * tolerance {
                break;
            }
            self.pass(end, target, 0.85);
            let error = self.positions[end].distance_squared(target);
            if error < best_error {
                best.clone_from(&self.rotations);
                best_error = error;
            }
        }
        self.rotations = best;
        Ok(())
    }

    fn pass(&mut self, endpoint: usize, goal: Vec3, weight: f32) {
        for joint in (0..endpoint).rev() {
            let position = self.positions[joint];
            let from = (self.positions[endpoint] - position).try_normalize();
            let to = (goal - position).try_normalize();
            if let (Some(from), Some(to)) = (from, to) {
                let delta = Quat::from_rotation_arc(from, to);
                self.turn(joint, Quat::IDENTITY.slerp(delta, weight));
            }
        }
    }
}

fn limit(reference: Quat, rotation: Quat, max_angle: f32) -> Quat {
    let angle = 2.0 * reference.dot(rotation).abs().clamp(0.0, 1.0).acos();
    if angle <= max_angle {
        rotation
    } else {
        reference.slerp(rotation, max_angle / angle).normalize()
    }
}
