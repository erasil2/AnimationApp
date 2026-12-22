use crate::{
    appendage::{ControlKey, Values},
    core::{EditState, LocalTransform, PoseEdit, Preview, Project, Rig},
    ik::Goal,
    keys::{KeyOperation, TIME_EPSILON},
    motion::{Curve, Span},
};
use anyhow::{Context, Result, ensure};
use glam::{Quat, Vec3};
use std::sync::Arc;

// Keep authored channels and controller inputs separate: solving twice would double a tail bend.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Frame {
    joints: Vec<(usize, LocalTransform)>,
    goals: Vec<(u64, Goal)>,
    controls: Vec<(u64, Values)>,
}

impl Frame {
    pub fn read(p: &Project, preview: Preview) -> Result<Self> {
        let rig = p.rig()?;
        let preview = p.safe_preview(p.clip_id, p.time, preview)?.0;
        let pose = p.preview_pose(p.clip_id, p.time, preview)?;
        ensure!(
            pose.ik.iter().all(|r| r.status != "unsupported_pose")
                && pose
                    .appendages
                    .iter()
                    .all(|r| r.status != "unsupported_pose"),
            "Unsupported joint pose. Check the solver and scale."
        );
        let t = p.sample_time();
        Ok(Self {
            joints: rig
                .order
                .iter()
                .copied()
                .filter(|&i| rig.nodes[i].joint)
                .map(|i| (i, pose.authored[i]))
                .collect(),
            goals: p
                .content
                .chains
                .iter()
                .map(|c| {
                    let v = preview
                        .goal
                        .filter(|(id, _)| *id == c.id)
                        .map_or_else(|| c.sample(p.clip_id, t), |(_, g)| g);
                    (c.id, v)
                })
                .collect(),
            controls: p
                .content
                .appendages
                .iter()
                .map(|c| {
                    let v = preview
                        .appendage
                        .filter(|(id, _)| *id == c.id)
                        .map_or_else(|| c.sample(p.clip_id, t), |(_, g)| g);
                    (c.id, v)
                })
                .collect(),
        })
    }

    fn write(&self, rig: &Rig, state: &mut EditState, id: usize, t: f32) -> Result<()> {
        let keys = self
            .joints
            .iter()
            .map(|&(node_id, v)| KeyOperation::Upsert {
                time_seconds: t,
                pose: PoseEdit {
                    node_id,
                    translation: Some(v.translation),
                    rotation: Some(v.rotation),
                    scale: Some(v.scale),
                },
            })
            .collect();
        Arc::make_mut(&mut state.clips[id]).edit(rig, keys)?;
        for &(chain, goal) in &self.goals {
            state
                .chains
                .iter_mut()
                .find(|c| c.id == chain)
                .context("IK configuration changed")?
                .set_goal(Some((id, t)), goal)?;
        }
        for &(ctrl, values) in &self.controls {
            let keys = state
                .appendages
                .iter_mut()
                .find(|c| c.id == ctrl)
                .context("Controller configuration changed")?
                .keys
                .entry(id)
                .or_default();
            let i = keys.partition_point(|k| k.time_seconds < t - TIME_EPSILON);
            if i < keys.len() && (keys[i].time_seconds - t).abs() <= TIME_EPSILON {
                keys[i].values = values;
            } else {
                keys.insert(
                    i,
                    ControlKey {
                        time_seconds: t,
                        values,
                    },
                );
            }
        }
        Ok(())
    }

    pub fn store(&self, p: &mut Project) -> Result<()> {
        self.write_pose(p, None)
    }

    pub fn write_pose(&self, p: &mut Project, step: Option<f32>) -> Result<()> {
        let id = p.clip_id.context("Choose a clip")?;
        let mut next = p.content.clone();
        self.write(p.rig()?, &mut next, id, p.time)?;
        if let Some(end) = step {
            let clip = Arc::make_mut(&mut next.clips[id]);
            clip.duration = clip.duration.max(end);
            next.transition(Span {
                clip: id,
                from: p.time,
                to: end,
                curve: Curve::Hold,
            })?;
        }
        next.validate(p.rig()?)?;
        p.commit(next);
        Ok(())
    }

    fn blend(&self, other: &Self, t: f32) -> Self {
        let mut out = self.clone();
        for ((_, a), (_, b)) in out.joints.iter_mut().zip(&other.joints) {
            a.translation = Vec3::from(a.translation)
                .lerp(b.translation.into(), t)
                .into();
            a.scale = Vec3::from(a.scale).lerp(b.scale.into(), t).into();
            a.rotation = Quat::from_array(a.rotation)
                .normalize()
                .slerp(Quat::from_array(b.rotation).normalize(), t)
                .to_array();
        }
        for ((_, a), (_, b)) in out.goals.iter_mut().zip(&other.goals) {
            a.target = a.target.lerp(b.target, t);
            a.pole = a.pole.lerp(b.pole, t);
        }
        for ((_, a), (_, b)) in out.controls.iter_mut().zip(&other.controls) {
            match (a, b) {
                (
                    Values::Tentacle {
                        target: a,
                        guide: g,
                    },
                    Values::Tentacle {
                        target: b,
                        guide: h,
                    },
                ) => {
                    *a = a.lerp(*b, t);
                    *g = g.lerp(*h, t);
                }
                (Values::Claw { opening: a }, Values::Claw { opening: b })
                | (Values::Tail { bend_degrees: a }, Values::Tail { bend_degrees: b }) => {
                    *a += (*b - *a) * t
                }
                _ => unreachable!("fixed rig during take"),
            }
        }
        out
    }

    // Reflect local rest-relative rotations in the rig's rest-space sagittal plane.
    pub fn mirror(&self, p: &Project) -> Result<Self> {
        let rig = p.rig()?;
        let mut out = self.clone();
        let side = |id: usize| -> usize {
            let name = &rig.nodes[id].name;
            for (a, b) in [("Left", "Right"), ("Right", "Left")] {
                if let Some(s) = name.strip_prefix(a)
                    && let Some(i) = rig
                        .nodes
                        .iter()
                        .position(|n| n.joint && n.name == format!("{b}{s}"))
                {
                    return i;
                }
            }
            for (a, b) in [(".L", ".R"), (".R", ".L"), ("_L", "_R"), ("_R", "_L")] {
                if let Some(n) = name.strip_suffix(a) {
                    let wanted = format!("{n}{b}");
                    if let Some(i) = rig
                        .nodes
                        .iter()
                        .position(|node| node.name == wanted && node.joint)
                    {
                        return i;
                    }
                }
            }
            id
        };
        let mut basis = vec![Quat::IDENTITY; rig.nodes.len()];
        let mut parents = basis.clone();
        for &i in &rig.order {
            parents[i] = rig.nodes[i].parent.map_or(Quat::IDENTITY, |j| basis[j]);
            basis[i] = parents[i] * Quat::from_array(rig.nodes[i].rest.rotation).normalize();
        }
        let reflect = |v: Vec3| Vec3::new(-v.x, v.y, v.z);
        for (i, x) in &mut out.joints {
            let j = side(*i);
            let a = rig.nodes[*i].rest;
            let b = rig.nodes[j].rest;
            let delta = parents[*i] * Quat::from_array(x.rotation) * basis[*i].inverse();
            let q = Quat::from_xyzw(delta.x, -delta.y, -delta.z, delta.w);
            x.rotation = (parents[j].inverse() * q * basis[j]).normalize().to_array();
            let d = parents[*i] * (Vec3::from(x.translation) - Vec3::from(a.translation));
            x.translation = (Vec3::from(b.translation) + parents[j].inverse() * reflect(d)).into();
            *i = j;
        }
        for (id, g) in &mut out.goals {
            let chain = p
                .content
                .chains
                .iter()
                .find(|c| c.id == *id)
                .context("IK configuration changed")?;
            *id = p
                .content
                .chains
                .iter()
                .find(|c| c.tip_id == side(chain.tip_id))
                .context("Create the opposite IK chain before mirroring")?
                .id;
            g.target = reflect(g.target);
            g.pole = reflect(g.pole);
        }
        for (_, value) in &mut out.controls {
            match value {
                Values::Tentacle { target, guide } => {
                    *target = reflect(*target);
                    *guide = reflect(*guide);
                }
                Values::Tail { bend_degrees } => *bend_degrees = -*bend_degrees,
                Values::Claw { .. } => {}
            }
        }
        Ok(out)
    }
}

#[derive(Clone)]
pub(crate) struct Take {
    pub start: f32,
    pub end: f32,
    pub(crate) fps: f32,
    pub clock: Option<f64>,
    previous: (f32, Frame),
    samples: Vec<(f32, Frame)>,
}

impl Take {
    pub fn arm(p: &Project, start: f32, end: f32, fps: f32) -> Result<Self> {
        ensure!(
            start >= 0. && start < end && end <= p.duration() && fps > 0.,
            "Choose a nonempty recording range"
        );
        let pose = Frame::read(p, Preview::default())?;
        ensure!(
            (end - start) * fps * (pose.joints.len().max(1) as f32) <= 1_000_000.,
            "Shorten the recording range for this rig"
        );
        Ok(Self {
            start,
            end,
            fps,
            clock: None,
            previous: (start, pose.clone()),
            samples: vec![(start, pose)],
        })
    }
    pub fn cursor(&self) -> f32 {
        self.previous.0
    }
    pub fn sample(&mut self, clock: f64, pose: Frame) -> bool {
        let origin = *self.clock.get_or_insert(clock);
        let time = (self.start + (clock - origin).max(0.) as f32).min(self.end);
        loop {
            let t = self.start + self.samples.len() as f32 / self.fps;
            if t > time || t >= self.end - TIME_EPSILON {
                break;
            }
            let fraction =
                ((t - self.previous.0) / (time - self.previous.0).max(1e-8)).clamp(0., 1.);
            self.samples
                .push((t, self.previous.1.blend(&pose, fraction)));
        }
        self.previous = (time, pose);
        time >= self.end
    }

    // Symmetric low pass on sampled transforms and controller inputs. Never
    // smooth solved IK joints twice or displace either end of a punch-in.
    fn filter(&mut self, passes: u32) {
        for _ in 0..passes {
            let mut previous = self.samples[0].1.clone();
            for i in 1..self.samples.len() {
                let next = self.samples.get(i + 1).map_or(&self.previous.1, |s| &s.1);
                let middle = previous.blend(next, 0.5);
                let smoothed = self.samples[i].1.blend(&middle, 0.5);
                previous = std::mem::replace(&mut self.samples[i].1, smoothed);
            }
        }
    }
    pub fn denoise(p: &mut Project, from: f32, to: f32, fps: f32, passes: u32) -> Result<()> {
        let mut sample = p.scratch();
        sample.time = from;
        let mut take = Self::arm(&sample, from, to, fps)?;
        ensure!(
            (to - from) * fps >= 2.0 - 1e-5,
            "Select at least three frames"
        );
        for i in 1..=((to - from) * fps).ceil() as usize {
            sample.time = (from + i as f32 / fps).min(to);
            if sample.time >= to - TIME_EPSILON {
                break;
            }
            take.samples
                .push((sample.time, Frame::read(&sample, Preview::default())?));
        }
        sample.time = to;
        take.previous = (to, Frame::read(&sample, Preview::default())?);
        take.finish_filtered(p, passes)
    }
    pub fn finish_filtered(&mut self, p: &mut Project, passes: u32) -> Result<()> {
        if passes > 0 {
            self.filter(passes);
        }
        self.finish(p)
    }
    pub fn finish(&self, p: &mut Project) -> Result<()> {
        let id = p.clip_id.context("Choose a clip")?;
        let rig = p.rig()?;
        let mut state = p.content.clone();
        let (from, to) = (self.start, self.cursor());
        ensure!(
            to - from > TIME_EPSILON,
            "Move a control before ending the take"
        );
        // Keep a sample on each adjacent frame so a track that had no keys cannot
        // extend the new pose over the rest of the clip via endpoint extrapolation.
        for time in [from - 1. / self.fps, to + 1. / self.fps] {
            if (0.0..=p.duration()).contains(&time) {
                let mut anchor = p.scratch();
                anchor.time = time;
                Frame::read(&anchor, Preview::default())?.write(rig, &mut state, id, time)?;
            }
        }
        let outside = |t: f32| t < from - TIME_EPSILON || t > to + TIME_EPSILON;
        let clip = Arc::make_mut(&mut state.clips[id]);
        for track in clip.tracks.iter_mut().filter(|t| rig.nodes[t.node].joint) {
            let stride = track.stride();
            let first = track.times.partition_point(|&t| t < from - TIME_EPSILON);
            let end = track.times.partition_point(|&t| t <= to + TIME_EPSILON);
            track.times.drain(first..end);
            track.values.drain(first * stride..end * stride);
        }
        for c in &mut state.chains {
            if let Some(keys) = c.keys.get_mut(&id) {
                keys.retain(|k| outside(k.time_seconds));
            }
        }
        for c in &mut state.appendages {
            if let Some(keys) = c.keys.get_mut(&id) {
                keys.retain(|k| outside(k.time_seconds));
            }
        }
        for (t, pose) in &self.samples {
            pose.write(rig, &mut state, id, *t)?;
        }
        self.previous.1.write(rig, &mut state, id, to)?;
        state.transition(Span {
            clip: id,
            from,
            to,
            curve: Curve::Original,
        })?;
        state.validate(rig)?;
        p.commit(state);
        p.set_view(Some(id), from)?;
        Ok(())
    }
}

impl Frame {
    pub(crate) fn validate_library(&self, rig: &Rig) -> Result<()> {
        let mut ids = std::collections::BTreeSet::new();
        for &(node_id, v) in &self.joints {
            ensure!(ids.insert(node_id), "Duplicate pose joint");
            PoseEdit {
                node_id,
                translation: Some(v.translation),
                rotation: Some(v.rotation),
                scale: Some(v.scale),
            }
            .validate(rig)?;
        }
        ensure!(
            ids.len() == rig.nodes.iter().filter(|n| n.joint).count(),
            "Incomplete pose library entry"
        );
        Ok(())
    }
    fn ordered(&mut self) {
        self.joints.sort_by_key(|v| v.0);
        self.goals.sort_by_key(|v| v.0);
        self.controls.sort_by_key(|v| v.0);
    }
}
impl Project {
    pub fn pose_library(
        &mut self,
        rev: u64,
        action: &str,
        name: &str,
        rename: Option<String>,
        mirror: bool,
        weight: f32,
    ) -> Result<()> {
        self.check_revision(rev)?;
        ensure!(
            !self.has_window_preview() && !self.has_pose_overrides(),
            "Finish temporary edits before using the pose library"
        );
        let valid = |n: &str| !n.trim().is_empty() && n.chars().count() <= 96;
        ensure!(valid(name), "Choose a short pose name");
        let mut state = self.content.clone();
        match action {
            "capture" => {
                ensure!(
                    !state.library.contains_key(name),
                    "Choose an unused pose name"
                );
                let mut f = Frame::read(self, Preview::default())?;
                if mirror {
                    f = f.mirror(self)?;
                }
                state.library.insert(name.to_owned(), f);
            }
            "apply" => {
                ensure!(weight > 0. && weight <= 1., "Weight must be in (0,1]");
                let mut f = state.library.get(name).context("Unknown pose")?.clone();
                if mirror {
                    f = f.mirror(self)?;
                }
                let mut base = Frame::read(self, Preview::default())?;
                base.ordered();
                f.ordered();
                ensure!(
                    base.joints
                        .iter()
                        .map(|x| x.0)
                        .eq(f.joints.iter().map(|x| x.0))
                        && base
                            .goals
                            .iter()
                            .map(|x| x.0)
                            .eq(f.goals.iter().map(|x| x.0))
                        && base
                            .controls
                            .iter()
                            .map(|x| (x.0, std::mem::discriminant(&x.1)))
                            .eq(f
                                .controls
                                .iter()
                                .map(|x| (x.0, std::mem::discriminant(&x.1)))),
                    "Controller configuration changed"
                );
                return base.blend(&f, weight).store(self);
            }
            "remove" | "rename" => {
                let v = state.library.remove(name).context("Unknown pose")?;
                if action == "rename" {
                    let next = rename.context("Missing new name")?;
                    ensure!(
                        valid(&next) && !state.library.contains_key(&next),
                        "Choose an unused pose name"
                    );
                    state.library.insert(next, v);
                }
            }
            _ => anyhow::bail!("Use capture, apply, rename or remove"),
        }
        state.validate(self.rig()?)?;
        self.commit(state);
        Ok(())
    }
}
