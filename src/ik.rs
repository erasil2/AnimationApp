use std::collections::BTreeMap;

use anyhow::{Context, Result, ensure};
use glam::{Mat3, Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};

use crate::{
    core::{Clip, LocalTransform, Pose, Rig},
    keys::{TIME_EPSILON, valid_time},
};

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Goal {
    pub target: Vec3,
    pub pole: Vec3,
}

impl Goal {
    pub fn validate(self) -> Result<()> {
        ensure!(
            self.target.is_finite() && self.pole.is_finite(),
            "Target and pole must be finite"
        );
        Ok(())
    }
}

#[derive(Clone, Copy, Deserialize, Serialize)]
pub struct GoalKey {
    pub time_seconds: f32,
    pub goal: Goal,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Chain {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_limits: Option<[[f32; 2]; 3]>,
    // On reorientation keep the current keyed pose in its old reference frame.
    // Every subsequent change of target or bend handle uses the new hinge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calibration: Option<(Goal, Vec3, Vec3)>,
    pub id: u64,
    pub name: String,
    pub root_id: usize,
    pub mid_id: usize,
    pub tip_id: usize,
    pub axis: Vec3,
    pub min_bend_degrees: f32,
    pub max_bend_degrees: f32,
    pub enabled: bool,
    pub goal: Goal,
    pub keys: BTreeMap<usize, Vec<GoalKey>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChainSetup {
    pub name: Option<String>,
    pub tip_id: usize,
    pub axis: Option<Vec3>,
    pub min_bend_degrees: f32,
    pub max_bend_degrees: f32,
}

#[derive(Clone, Serialize)]
pub struct IkResult {
    pub chain_id: u64,
    pub status: &'static str,
    pub requested_position: Vec3,
    pub achieved_position: Vec3,
    pub residual_meters: f32,
    pub bend_degrees: Option<f32>,
    pub detail: Option<String>,
}

impl Chain {
    pub fn create(id: u64, rig: &Rig, pose: &Pose, setup: ChainSetup) -> Result<Self> {
        let tip = rig
            .nodes
            .get(setup.tip_id)
            .filter(|node| node.joint)
            .context("Select a valid end joint")?;
        let mid = tip.parent.context("End joint has no parent")?;
        let root = rig.nodes[mid]
            .parent
            .context("End joint has no grandparent")?;
        ensure!(
            rig.nodes[mid].joint && rig.nodes[root].joint,
            "IK requires three consecutive joints"
        );
        let mid_rotation = Quat::from_array(rig.nodes[mid].rest.rotation).normalize();
        let upper = mid_rotation.inverse()
            * Vec3::from_array(rig.nodes[mid].rest.translation).normalize_or_zero();
        let lower = Vec3::from_array(tip.rest.translation).normalize_or_zero();
        let axis = setup
            .axis
            .unwrap_or_else(|| {
                let cross = upper.cross(lower);
                if cross.length_squared() > 1e-8 {
                    cross.normalize()
                } else {
                    perpendicular(upper)
                }
            })
            .normalize_or_zero();

        let origin = position(pose.world[root]);
        let elbow = position(pose.world[mid]);
        let target = position(pose.world[setup.tip_id]);
        let direction = unit_or(target - origin, Vec3::X);
        let fallback = perpendicular(direction);
        let preferred = direction.cross(pose.world[mid].transform_vector3(axis));
        let side = unit_or(
            on_plane(elbow - origin, direction),
            unit_or(preferred, fallback),
        );
        let span = origin.distance(elbow) + elbow.distance(target);
        let chain = Self {
            root_limits: None,
            calibration: None,
            id,
            name: setup
                .name
                .filter(|name| !name.trim().is_empty())
                .unwrap_or_else(|| tip.name.clone()),
            root_id: root,
            mid_id: mid,
            tip_id: setup.tip_id,
            axis,
            min_bend_degrees: setup.min_bend_degrees,
            max_bend_degrees: setup.max_bend_degrees,
            enabled: true,
            goal: Goal {
                target,
                pole: elbow + side * span.max(0.05),
            },
            keys: BTreeMap::new(),
        };
        chain.validate_geometry(rig)?;
        Ok(chain)
    }

    pub fn joints(&self) -> [usize; 3] {
        [self.root_id, self.mid_id, self.tip_id]
    }

    fn validate_geometry(&self, rig: &Rig) -> Result<()> {
        let [root, mid, tip] = self.joints();
        ensure!(
            self.joints()
                .into_iter()
                .all(|id| rig.nodes.get(id).is_some_and(|node| node.joint))
                && rig.nodes[mid].parent == Some(root)
                && rig.nodes[tip].parent == Some(mid),
            "IK requires three consecutive joints"
        );
        ensure!(
            (self.axis.length_squared() - 1.0).abs() < 0.001,
            "Hinge axis must be a unit direction"
        );
        ensure!(
            (0.0..=180.0).contains(&self.min_bend_degrees)
                && (self.min_bend_degrees..=180.0).contains(&self.max_bend_degrees),
            "Bend limits must satisfy 0 ≤ min ≤ max ≤ 180 degrees"
        );
        if let Some(limits) = self.root_limits {
            for [min, max] in limits {
                ensure!(
                    min >= -180. && min <= max && max <= 180.,
                    "Local angle limits require -180 ≤ min ≤ max ≤ 180"
                );
            }
        }
        self.goal.validate()?;
        let upper = rig.nodes[mid].rest.translation.into();
        let lower = rig.nodes[tip].rest.translation.into();
        self.hinge_geometry(rig, upper, lower, self.axis)?;
        if let Some((goal, axis, pole)) = self.calibration {
            goal.validate()?;
            ensure!(
                axis.is_normalized() && pole.is_finite(),
                "Invalid calibrated hinge"
            );
            self.hinge_geometry(rig, upper, lower, axis)?;
        }
        Ok(())
    }

    pub fn validate(&self, rig: &Rig, clips: &[std::sync::Arc<Clip>]) -> Result<()> {
        self.validate_geometry(rig)?;
        for (&clip, keys) in &self.keys {
            let duration = clips.get(clip).context("Unknown clip in IK keys")?.duration;
            ensure!(
                keys.windows(2)
                    .all(|pair| pair[0].time_seconds < pair[1].time_seconds),
                "IK target keys must have increasing times"
            );
            for key in keys {
                ensure!(
                    (0.0..=duration).contains(&key.time_seconds),
                    "IK target key lies outside its clip"
                );
                key.goal.validate()?;
            }
        }
        Ok(())
    }

    pub fn sample(&self, clip: Option<usize>, time: f32) -> Goal {
        let Some(keys) = clip
            .and_then(|id| self.keys.get(&id))
            .filter(|keys| !keys.is_empty())
        else {
            return self.goal;
        };
        let right = keys.partition_point(|key| key.time_seconds <= time);
        match (
            right.checked_sub(1).and_then(|i| keys.get(i)),
            keys.get(right),
        ) {
            (Some(a), Some(b)) => {
                let t = (time - a.time_seconds) / (b.time_seconds - a.time_seconds);
                Goal {
                    target: a.goal.target.lerp(b.goal.target, t),
                    pole: a.goal.pole.lerp(b.goal.pole, t),
                }
            }
            (Some(key), None) | (None, Some(key)) => key.goal,
            (None, None) => self.goal,
        }
    }

    pub fn set_goal(&mut self, at: Option<(usize, f32)>, goal: Goal) -> Result<()> {
        goal.validate()?;
        let Some((clip, time_seconds)) = at else {
            self.goal = goal;
            return Ok(());
        };
        valid_time(time_seconds)?;
        let keys = self.keys.entry(clip).or_default();
        let index = keys.partition_point(|key| key.time_seconds < time_seconds);
        if let Some(key) = [Some(index), index.checked_sub(1)]
            .into_iter()
            .flatten()
            .find(|&i| {
                keys.get(i)
                    .is_some_and(|key| (key.time_seconds - time_seconds).abs() <= TIME_EPSILON)
            })
        {
            keys[key].goal = goal;
        } else {
            keys.insert(index, GoalKey { time_seconds, goal });
        }
        Ok(())
    }

    pub fn delete_goal_key(&mut self, clip: usize, time: f32) -> Result<()> {
        let keys = self
            .keys
            .get_mut(&clip)
            .context("No IK keys in this clip")?;
        let index = keys
            .iter()
            .position(|key| (key.time_seconds - time).abs() <= TIME_EPSILON)
            .context("No IK key at this time")?;
        keys.remove(index);
        Ok(())
    }

    fn hinge_geometry(
        &self,
        rig: &Rig,
        upper: Vec3,
        lower: Vec3,
        axis: Vec3,
    ) -> Result<(Vec3, Vec3, f32)> {
        ensure!(
            upper.length() > 1e-6 && lower.length() > 1e-6,
            "IK segment has zero length"
        );
        let rotation = Quat::from_array(rig.nodes[self.mid_id].rest.rotation).normalize();
        let upper = upper.normalize();
        let lower = rotation * lower.normalize();
        let hinge = rotation * axis;
        ensure!(
            hinge.dot(upper).abs() < 0.005 && hinge.dot(lower).abs() < 0.005,
            "Hinge axis must be perpendicular to both segments in the joint's rest frame"
        );
        let reference = hinge.dot(upper.cross(lower)).atan2(upper.dot(lower));
        Ok((upper, hinge, reference))
    }

    pub fn calibrated(&self, goal: Goal) -> (Vec3, Vec3) {
        if let Some((anchor, axis, pole)) = self.calibration
            && anchor.target.abs_diff_eq(goal.target, 1e-6)
            && anchor.pole.abs_diff_eq(goal.pole, 1e-6)
        {
            return (axis, pole);
        }
        (self.axis, goal.pole)
    }

    pub fn solve(
        &self,
        rig: &Rig,
        local: &mut [LocalTransform],
        world: &[Mat4],
        goal: Goal,
        root_rule: Option<crate::joint::Rule>,
    ) -> Result<(f32, Option<&'static str>)> {
        let [root_id, mid_id, tip_id] = self.joints();
        let [root, mid, tip] = [local[root_id], local[mid_id], local[tip_id]];
        let upper = Vec3::from_array(mid.translation);
        let lower = Vec3::from_array(tip.translation);
        let (axis, pole) = self.calibrated(goal);
        let (model_upper, model_hinge, reference) = self.hinge_geometry(rig, upper, lower, axis)?;
        let root_scale = uniform_scale(root.scale)?;
        let mid_scale = uniform_scale(mid.scale)?;
        let a = upper.length() * root_scale;
        let b = lower.length() * root_scale * mid_scale;
        let parent = rig.nodes[root_id]
            .parent
            .map_or(Mat4::IDENTITY, |parent| world[parent]);
        let inverse = parent.inverse();
        ensure!(inverse.is_finite(), "IK parent transform is singular");
        let origin = Vec3::from_array(root.translation);
        let wanted = inverse.transform_point3(goal.target) - origin;
        let raw_distance = wanted.length();
        ensure!(
            raw_distance.is_finite(),
            "IK target is too far from the coordinate origin"
        );
        let incoming_rotation = Quat::from_array(root.rotation).normalize();
        let current_direction = inverse.transform_point3(position(world[tip_id])) - origin;
        let direction = unit_or(
            wanted,
            unit_or(current_direction, incoming_rotation * model_upper),
        );
        let anchored_side = direction.cross(incoming_rotation * model_hinge);
        let preferred = on_plane(inverse.transform_point3(pole) - origin, direction);
        let side = unit_or(preferred, unit_or(anchored_side, perpendicular(direction)));

        let cosine =
            ((raw_distance * raw_distance - a * a - b * b) / (2.0 * a * b)).clamp(-1.0, 1.0);
        let raw_bend = cosine.acos();
        let min = self.min_bend_degrees.to_radians();
        let max = self.max_bend_degrees.to_radians();
        let mut bend = raw_bend.clamp(min, max);
        let distance = ((a - b).powi(2) + 4.0 * a * b * (bend * 0.5).cos().powi(2)).sqrt();
        let along = if distance > 1e-6 {
            ((distance * distance + a * a - b * b) / (2.0 * distance)).clamp(-a, a)
        } else {
            0.0
        };
        let height = (a * a - along * along).max(0.0).sqrt();
        let desired_upper = (direction * along + side * height).normalize();
        let desired_hinge = side.cross(direction).normalize();
        let root_rotation =
            basis(desired_upper, desired_hinge) * basis(model_upper, model_hinge).inverse();
        let mut mid_rotation = Quat::from_array(rig.nodes[mid_id].rest.rotation).normalize()
            * Quat::from_axis_angle(axis, bend - reference);
        ensure!(
            root_rotation.is_finite() && mid_rotation.is_finite(),
            "Could not solve IK orientation"
        );
        let mut solved = root_rotation.normalize();
        let mut limited = false;
        if let Some(limits) = self.root_limits {
            let rest = Quat::from_array(rig.nodes[root_id].rest.rotation).normalize();
            let (x, y, z) = (rest.inverse() * solved).to_euler(glam::EulerRot::XYZ);
            let mut angles = [x, y, z];
            for (angle, [lo, hi]) in angles.iter_mut().zip(limits) {
                let clamped = angle.clamp(lo.to_radians(), hi.to_radians());
                limited |= (*angle - clamped).abs() > 1e-6;
                *angle = clamped;
            }
            if limited {
                solved =
                    rest * Quat::from_euler(glam::EulerRot::XYZ, angles[0], angles[1], angles[2]);
            }
        }
        if let Some(rule) = root_rule.filter(|r| r.enabled) {
            let rest = Quat::from_array(rig.nodes[root_id].rest.rotation).normalize();
            let q = rule.constrain(rest, solved);
            if q.dot(solved).abs() < 1. - 1e-7 {
                limited = true;
                // Minimize endpoint distance under a restricted shoulder or hip.
                // For a fixed root the closest hinge angle follows from projection.
                let optimize = |root: Quat| {
                    let to = root.inverse() * wanted - model_upper * a;
                    let y = to.dot(model_hinge.cross(model_upper));
                    let x = to.dot(model_upper);
                    let error = |angle: f32| {
                        let v = model_upper * a
                            + Quat::from_axis_angle(model_hinge, angle) * model_upper * b;
                        (root * v - wanted).length_squared()
                    };
                    let mut angle = y.atan2(x).clamp(min, max);
                    if error(max) < error(angle) {
                        angle = max;
                    }
                    (error(angle), angle)
                };
                solved = q;
                let mut best = optimize(q);
                let mut step = 0.7;
                for _ in 0..16 {
                    let previous = best.0;
                    for axis in [Vec3::X, Vec3::Y, Vec3::Z] {
                        for sign in [-1., 1.] {
                            let candidate = rule.constrain(
                                rest,
                                solved * Quat::from_axis_angle(rule.frame * axis, step * sign),
                            );
                            let e = optimize(candidate);
                            if e.0 + 1e-10 < best.0 {
                                best = e;
                                solved = candidate;
                            }
                        }
                    }
                    if previous == best.0 {
                        step *= 0.5;
                    }
                }
                bend = best.1;
                mid_rotation = Quat::from_array(rig.nodes[mid_id].rest.rotation).normalize()
                    * Quat::from_axis_angle(axis, bend - reference);
            } else {
                solved = q;
            }
        }
        local[root_id].rotation = solved.to_array();
        local[mid_id].rotation = mid_rotation.normalize().to_array();

        let reason = if limited {
            Some("local_axis_limit")
        } else if raw_distance > a + b + 1e-5 {
            Some("out_of_reach")
        } else if raw_distance + 1e-5 < (a - b).abs() {
            Some("inside_reach")
        } else if raw_bend < min - 1e-5 {
            Some("min_bend_limit")
        } else if raw_bend > max + 1e-5 {
            Some("max_bend_limit")
        } else {
            None
        };
        Ok((bend.to_degrees(), reason))
    }
}

fn uniform_scale(scale: [f32; 3]) -> Result<f32> {
    let [x, y, z] = scale;
    ensure!(
        x > 1e-6 && (x - y).abs() <= x * 0.0001 && (x - z).abs() <= x * 0.0001,
        "IK links require positive uniform scale"
    );
    Ok(x)
}

fn position(matrix: Mat4) -> Vec3 {
    matrix.w_axis.truncate()
}

fn on_plane(vector: Vec3, normal: Vec3) -> Vec3 {
    vector - normal * vector.dot(normal)
}

fn perpendicular(direction: Vec3) -> Vec3 {
    let axis = if direction.x.abs() < 0.8 {
        Vec3::X
    } else {
        Vec3::Y
    };
    direction.cross(axis).normalize_or_zero()
}

fn unit_or(vector: Vec3, fallback: Vec3) -> Vec3 {
    if vector.length_squared() > 1e-10 {
        vector.normalize()
    } else {
        fallback
    }
}

fn basis(upper: Vec3, axis: Vec3) -> Quat {
    let binormal = axis.cross(upper).normalize();
    Quat::from_mat3(&Mat3::from_cols(upper, binormal, upper.cross(binormal))).normalize()
}
