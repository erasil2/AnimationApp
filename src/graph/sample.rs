use super::*;
use crate::core::{Clip, Interpolation, Property, Track};
use glam::Vec4;
use std::{path::Path, sync::Arc};

#[derive(Serialize, Clone)]
pub struct Sample {
    pub time_seconds: f32,
    pub position_m: Vec3,
    pub speed_m_s: Option<f32>,
    pub velocity_m_s: Option<Vec3>,
    pub acceleration_m_s2: Option<Vec3>,
    pub turn_deg_s: Option<f32>,
    pub target_m: Option<Vec3>,
}
fn grid(start: f32, end: f32, fps: u32, max: usize) -> Result<Vec<f32>> {
    ensure!(
        start >= 0. && start < end && (1..=240).contains(&fps),
        "Use a nonempty interval and 1..240 FPS"
    );
    let n = ((end - start) * fps as f32).round().max(1.) as usize;
    ensure!(n < max, "Shorten the range or lower FPS");
    Ok((0..=n)
        .map(|i| {
            if i == n {
                end
            } else {
                start + (end - start) * (i as f32 / n as f32)
            }
        })
        .collect())
}
impl Project {
    pub fn graph_samples(&self, node: usize, from: f32, to: f32, fps: u32) -> Result<Vec<Sample>> {
        let rig = self.rig()?;
        ensure!(
            to <= self.duration() && rig.nodes.get(node).is_some_and(|n| n.joint),
            "Unknown joint or time outside clip"
        );
        let mut path = vec![];
        let mut current = Some(node);
        while let Some(id) = current {
            path.push(id);
            current = rig.nodes[id].parent;
        }
        let chain = self.content.chains.iter().find(|c| c.tip_id == node);
        let mut result = Vec::new();
        let mut prev: Option<(Vec3, Quat)> = None;
        let mut velocity = None;
        let times = grid(from, to, fps, 2001)?;
        let dt = (to - from) / (times.len() - 1) as f32;
        ensure!(dt > 1e-6, "Range too small");
        for time_seconds in times {
            let pose = self.pose(self.clip_id, time_seconds)?;
            let position_m = pose.world[node].w_axis.truncate();
            let rotation = path
                .iter()
                .rev()
                .fold(Quat::IDENTITY, |q, &id| {
                    q * Quat::from_array(pose.local[id].rotation).normalize()
                })
                .normalize();
            let v = prev.map(|(p, _)| (position_m - p) / dt);
            let turn_deg_s = prev.map(|(_, q)| {
                let d = q.inverse() * rotation;
                2. * d.xyz().length().atan2(d.w.abs()).to_degrees() / dt
            });
            let target_m = chain
                .and_then(|c| pose.ik.iter().find(|r| r.chain_id == c.id))
                .map(|ik| ik.requested_position);
            result.push(Sample {
                time_seconds,
                position_m,
                speed_m_s: v.map(|v| v.length()),
                velocity_m_s: v,
                acceleration_m_s2: v.zip(velocity).map(|(a, b)| (a - b) / dt),
                turn_deg_s,
                target_m,
            });
            prev = Some((position_m, rotation));
            velocity = v;
        }
        Ok(result)
    }

    pub fn base_curve(&self, node: usize, ch: Channel, axis: usize) -> Result<Curve> {
        let id = self.clip_id.context("Choose a clip")?;
        let rig = self.rig()?;
        ensure!(
            axis < 3 && rig.nodes.get(node).is_some_and(|n| n.joint),
            "Choose a joint and axis"
        );
        let clip = self.clip(id)?;
        let mut keys = vec![];
        let mut add = |t, value, mode| {
            keys.push(Key {
                time_seconds: t,
                value,
                mode,
                handles: None,
            })
        };
        if ch.ik() {
            let c = self
                .content
                .chains
                .iter()
                .find(|c| c.tip_id == node)
                .context("Choose an IK tip")?;
            let get = |g: Goal| {
                if ch == Channel::IkTarget {
                    g.target[axis]
                } else {
                    g.pole[axis]
                }
            };
            if let Some(k) = c.keys.get(&id).filter(|k| !k.is_empty()) {
                for v in k {
                    add(v.time_seconds, get(v.goal), Mode::Linear);
                }
            } else {
                add(0., get(c.goal), Mode::Linear);
            }
        } else {
            let track = clip.tracks.iter().find(|v| {
                v.node == node
                    && matches!(
                        (ch, v.property),
                        (Channel::Translation, Property::Translation)
                            | (Channel::Rotation, Property::Rotation)
                    )
            });
            let mut prev: Option<f32> = None;
            for &t in track.map_or(&[0.][..], |v| v.times.as_slice()) {
                let mut x = rig.nodes[node].rest;
                if let Some(v) = track {
                    v.apply(t, &mut x);
                }
                let value = if ch == Channel::Rotation {
                    let (a, b, c) = Quat::from_array(x.rotation)
                        .normalize()
                        .to_euler(EulerRot::XYZ);
                    let mut v = [a, b, c][axis].to_degrees();
                    if let Some(last) = prev {
                        v += 360. * ((last - v) / 360.).round();
                    }
                    prev = Some(v);
                    v
                } else {
                    x.translation[axis]
                };
                add(
                    t,
                    value,
                    if track.is_some_and(|v| matches!(v.interpolation, Interpolation::Step)) {
                        Mode::Hold
                    } else {
                        Mode::Linear
                    },
                );
            }
        }
        Ok(Curve {
            node_id: node,
            axis,
            channel: ch,
            keys,
            bounded: false,
        })
    }

    // Write an independent project, with no procedural controllers that could apply twice.
    pub fn bake_graph(&self, path: &Path, fps: u32) -> Result<usize> {
        let rig = self.rig()?;
        let id = self.clip_id.context("Choose a clip")?;
        ensure!(
            path.is_absolute() && !path.try_exists()? && crate::project_file::is_project(path),
            "Use a new absolute .animproj path"
        );
        let c = self.clip(id)?;
        let times = grid(0., c.duration, fps, 12001)?;
        ensure!(
            rig.nodes.len().saturating_mul(times.len()) <= 1_000_000,
            "Too many baked transforms"
        );
        let mut tracks = Vec::new();
        for (node, n) in rig.nodes.iter().enumerate() {
            if !n.joint && !c.tracks.iter().any(|v| v.node == node) {
                continue;
            }
            for property in [Property::Translation, Property::Rotation, Property::Scale] {
                tracks.push(Track {
                    node,
                    property,
                    interpolation: Interpolation::Linear,
                    times: times.clone(),
                    values: Vec::with_capacity(times.len()),
                });
            }
        }
        for &t in &times {
            let pose = self.pose(Some(id), t)?;
            for tr in &mut tracks {
                let v = pose.local[tr.node];
                tr.values.push(match tr.property {
                    Property::Translation => Vec3::from(v.translation).extend(0.),
                    Property::Scale => Vec3::from(v.scale).extend(0.),
                    Property::Rotation => {
                        let q = Vec4::from(v.rotation);
                        if tr.values.last().is_some_and(|a| a.dot(q) < 0.) {
                            -q
                        } else {
                            q
                        }
                    }
                });
            }
        }
        let mut copy = self.scratch();
        copy.content = EditState {
            clips: vec![Arc::new(Clip {
                name: format!("{} · FK", c.name),
                duration: c.duration,
                tracks,
            })],
            reels: self
                .content
                .reels
                .get(&id)
                .cloned()
                .map(|v| (0, v))
                .into_iter()
                .collect(),
            sequences: self
                .content
                .sequences
                .get(&id)
                .cloned()
                .map(|s| (0, s))
                .into_iter()
                .collect(),
            attacks: self
                .content
                .attacks
                .get(&id)
                .cloned()
                .map(|a| (0, a))
                .into_iter()
                .collect(),
            props: self.content.props.clone(),
            collisions: self.content.collisions.clone(),
            hitboxes: self.content.hitboxes.clone(),
            masses: self.content.masses.clone(),
            ..Default::default()
        };
        copy.clip_id = Some(0);
        copy.content.validate(rig)?;
        crate::project_file::checkpoint(&copy, path)?;
        Ok(times.len())
    }
}
