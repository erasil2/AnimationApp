//! Per-clip animation layers. Graph time is the original playhead, independent
//! of the base animation's ease/hold clock. Lengths use metres, rotations degrees.
use crate::core::{EditState, LocalTransform, Project, Rig};
use crate::ik::Goal;
use anyhow::{Context, Result, ensure};
use glam::{EulerRot, Quat, Vec3};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
mod operations;
mod sample;
pub use operations::{ArcEdit, LayerEdit};
#[cfg(feature = "desktop")]
pub use sample::Sample;

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Blend {
    #[default]
    Additive,
    Override,
}
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    #[default]
    Translation,
    Rotation,
    IkTarget,
    IkPole,
}
impl Channel {
    pub fn ik(self) -> bool {
        matches!(self, Self::IkTarget | Self::IkPole)
    }
}
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Hold,
    Linear,
    EaseIn,
    EaseOut,
    #[default]
    Smooth,
    Bezier,
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Key {
    pub time_seconds: f32,
    pub value: f32,
    #[serde(default)]
    pub mode: Mode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handles: Option<[[f32; 2]; 2]>,
}

pub fn cubic(a: f32, b: f32, c: f32, d: f32, u: f32) -> f32 {
    let v = 1. - u;
    v * v * v * a + 3. * v * v * u * b + 3. * v * u * u * c + u * u * u * d
}
impl Key {
    pub fn handles(self, b: Self) -> [[f32; 2]; 2] {
        if self.mode == Mode::Bezier
            && let Some(h) = self.handles
        {
            return h;
        }
        let (y0, y1) = match self.mode {
            Mode::EaseIn => (self.value, self.value),
            Mode::EaseOut => (b.value, b.value),
            Mode::Linear => (
                self.value + (b.value - self.value) / 3.,
                b.value - (b.value - self.value) / 3.,
            ),
            _ => (self.value, b.value),
        };
        [[1. / 3., y0], [2. / 3., y1]]
    }
    fn sample(self, b: Self, t: f32) -> f32 {
        let x = ((t - self.time_seconds) / (b.time_seconds - self.time_seconds)).clamp(0., 1.);
        if x <= 0. || self.mode == Mode::Hold {
            return self.value;
        }
        if x >= 1. {
            return b.value;
        }
        let u = match self.mode {
            Mode::Hold => 0.,
            Mode::Linear => x,
            Mode::Smooth => x * x * (3. - 2. * x),
            Mode::EaseIn => x * x * x,
            Mode::EaseOut => 1. - (1. - x).powi(3),
            Mode::Bezier => {
                let [[ax, ay], [bx, by]] = self.handles(b);
                // Solve the monotone x component before evaluating y.
                let (mut lo, mut hi) = (0., 1.);
                for _ in 0..25 {
                    let m = (lo + hi) * 0.5;
                    if cubic(0., ax, bx, 1., m) < x {
                        lo = m;
                    } else {
                        hi = m;
                    }
                }
                return cubic(self.value, ay, by, b.value, (lo + hi) * 0.5);
            }
        };
        self.value + (b.value - self.value) * u
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Curve {
    pub node_id: usize,
    pub channel: Channel,
    pub axis: usize,
    #[serde(default)]
    pub bounded: bool,
    pub keys: Vec<Key>,
}
impl Curve {
    pub fn sample(&self, t: f32) -> Option<f32> {
        let i = self.keys.partition_point(|k| k.time_seconds <= t);
        if i == 0 {
            return (!self.bounded).then(|| self.keys[0].value);
        }
        let a = self.keys[i - 1];
        if let Some(&b) = self.keys.get(i) {
            Some(a.sample(b, t))
        } else {
            (!self.bounded || a.time_seconds == t).then_some(a.value)
        }
    }
    pub fn matches(&self, node: usize, channel: Channel, axis: usize) -> bool {
        self.node_id == node && self.channel == channel && self.axis == axis
    }
    fn validate(&self, rig: &Rig, state: &EditState, end: f32) -> Result<()> {
        ensure!(
            rig.nodes.get(self.node_id).is_some_and(|n| n.joint) && self.axis < 3,
            "Unknown joint or axis"
        );
        if self.channel.ik() {
            ensure!(
                state.chains.iter().any(|c| c.tip_id == self.node_id),
                "Choose an IK tip, or remove its graph channels before removing the IK chain"
            );
        }
        ensure!(
            !self.keys.is_empty() && self.keys.len() <= 20000,
            "Invalid key count"
        );
        for (i, k) in self.keys.iter().enumerate() {
            ensure!(
                (0.0..=end).contains(&k.time_seconds) && k.value.abs() <= 100000.,
                "Key outside clip or value out of range"
            );
            ensure!(
                i == 0
                    || k.time_seconds - self.keys[i - 1].time_seconds > crate::keys::TIME_EPSILON,
                "Use strictly ascending, distinct key times"
            );
            if let Some([[x1, y1], [x2, y2]]) = k.handles {
                ensure!(
                    k.mode == Mode::Bezier
                        && 0. <= x1
                        && x1 <= x2
                        && x2 <= 1.
                        && y1.abs() <= 100000.
                        && y2.abs() <= 100000.,
                    "Bezier handles require 0 <= x1 <= x2 <= 1 and finite values"
                );
            } else {
                ensure!(k.mode != Mode::Bezier, "Set two handles for Bezier");
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Layer {
    pub layer_id: u64,
    pub name: String,
    pub weight: f32,
    pub blend: Blend,
    pub muted: bool,
    pub solo: bool,
    pub locked: bool,
    pub mask: Vec<usize>,
    pub curves: Vec<Curve>,
}

impl Layer {
    #[cfg(feature = "desktop")]
    pub fn curve(&self, node: usize, channel: Channel, axis: usize) -> Option<&Curve> {
        self.curves.iter().find(|c| c.matches(node, channel, axis))
    }
    fn permits(&self, node: usize) -> bool {
        self.mask.is_empty() || self.mask.contains(&node)
    }
    fn apply(&self, base: f32, value: f32) -> f32 {
        match self.blend {
            Blend::Additive => base + value * self.weight,
            Blend::Override => base + (value - base) * self.weight,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Stack {
    pub layers: Vec<Layer>,
    pub next_id: u64,
}
impl Stack {
    pub fn validate(&self, rig: &Rig, state: &EditState, clip: usize) -> Result<()> {
        let end = state
            .clips
            .get(clip)
            .context("Unknown layer clip")?
            .duration;
        let mut ids = BTreeSet::new();
        ensure!(self.layers.len() <= 128, "Limit of 128 layers per clip");
        for l in &self.layers {
            ensure!(
                l.layer_id < self.next_id && ids.insert(l.layer_id),
                "Invalid layer ID"
            );
            ensure!(
                !l.name.trim().is_empty()
                    && l.name.chars().count() <= 96
                    && (0.0..=1.).contains(&l.weight),
                "Invalid layer name or weight"
            );
            let mut mask = BTreeSet::new();
            ensure!(
                l.mask
                    .iter()
                    .all(|&i| rig.nodes.get(i).is_some_and(|n| n.joint) && mask.insert(i)),
                "Invalid layer mask"
            );
            let mut used = BTreeSet::new();
            for c in &l.curves {
                ensure!(
                    used.insert((c.node_id, c.channel, c.axis)),
                    "Duplicate channel"
                );
                c.validate(rig, state, end)?;
            }
        }
        Ok(())
    }
    pub fn active(&self) -> impl Iterator<Item = &Layer> {
        let solo = self.layers.iter().any(|l| l.solo && !l.muted);
        self.layers
            .iter()
            .filter(move |l| !l.muted && l.weight > 0. && (!solo || l.solo))
    }
    pub fn times(&self) -> impl Iterator<Item = f32> + '_ {
        self.active()
            .flat_map(|l| l.curves.iter().filter(|c| l.permits(c.node_id)))
            .flat_map(|c| c.keys.iter().map(|k| k.time_seconds))
    }
    pub fn local(&self, t: f32, local: &mut [LocalTransform], updated: &mut [bool]) {
        for l in self.active() {
            for c in &l.curves {
                let i = c.node_id;
                if c.channel.ik() || !l.permits(i) {
                    continue;
                }
                let Some(v) = c.sample(t) else { continue };
                match c.channel {
                    Channel::Translation => {
                        let a = &mut local[i].translation[c.axis];
                        *a = l.apply(*a, v);
                    }
                    Channel::Rotation => {
                        let q = Quat::from_array(local[i].rotation).normalize();
                        let out = match l.blend {
                            Blend::Additive => {
                                q * Quat::from_axis_angle(
                                    [Vec3::X, Vec3::Y, Vec3::Z][c.axis],
                                    (v * l.weight).to_radians(),
                                )
                            }
                            Blend::Override => {
                                let (x, y, z) = q.to_euler(EulerRot::XYZ);
                                let mut angles = [x, y, z];
                                angles[c.axis] = v.to_radians();
                                q.slerp(
                                    Quat::from_euler(
                                        EulerRot::XYZ,
                                        angles[0],
                                        angles[1],
                                        angles[2],
                                    ),
                                    l.weight,
                                )
                            }
                        };
                        local[i].rotation = out.normalize().to_array();
                    }
                    _ => unreachable!(),
                }
                updated[i] = true;
            }
        }
    }
    pub fn goal(&self, t: f32, id: usize, g: &mut Goal) {
        for l in self.active().filter(|l| l.permits(id)) {
            for c in l
                .curves
                .iter()
                .filter(|c| c.node_id == id && c.channel.ik())
            {
                if let Some(v) = c.sample(t) {
                    let dst = if c.channel == Channel::IkTarget {
                        &mut g.target
                    } else {
                        &mut g.pole
                    };
                    dst[c.axis] = l.apply(dst[c.axis], v);
                }
            }
        }
    }
}
impl Project {
    pub fn stack(&self) -> Option<&Stack> {
        self.clip_id.and_then(|id| self.content.graphs.get(&id))
    }
}

impl Project {
    pub fn graph_times(&self) -> Vec<f32> {
        let mut times: Vec<_> = self.stack().into_iter().flat_map(Stack::times).collect();
        times.sort_by(f32::total_cmp);
        times.dedup();
        times
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn key(t: f32, y: f32, mode: Mode) -> Key {
        Key {
            time_seconds: t,
            value: y,
            mode,
            handles: None,
        }
    }
    #[test]
    fn graph_segment_shapes_and_bezier_time_inversion() {
        let mut a = key(2., 0., Mode::Linear);
        let b = key(4., 8., Mode::Linear);
        for (mode, want) in [
            (Mode::Linear, 4.),
            (Mode::Smooth, 4.),
            (Mode::Hold, 0.),
            (Mode::EaseIn, 1.),
            (Mode::EaseOut, 7.),
        ] {
            a.mode = mode;
            assert!((a.sample(b, 3.) - want).abs() < 1e-5);
        }
        a.mode = Mode::Bezier;
        a.handles = Some([[0.05, 12.], [0.35, 7.]]);
        let clock = 2. + 2. * cubic(0., 0.05, 0.35, 1., 0.5);
        assert!((a.sample(b, clock) - cubic(0., 12., 7., 8., 0.5)).abs() < 1e-5);
        let c = Curve {
            channel: Channel::IkTarget,
            node_id: 0,
            axis: 0,
            bounded: true,
            keys: vec![a, b],
        };
        assert_eq!(c.sample(1.9), None);
        assert_eq!(c.sample(4.), Some(8.));
        assert_eq!(c.sample(4.1), None);
    }
    #[test]
    fn graph_override_order_and_mask_are_non_destructive() {
        let mut p = Project::default();
        crate::avatar::create_avatar(&mut p, true).unwrap();
        let id = p
            .rig()
            .unwrap()
            .nodes
            .iter()
            .position(|n| n.name == "Head")
            .unwrap();
        let raw = p.pose(Some(0), 0.).unwrap().local[id].translation[0];
        let value = |p: &Project| p.pose(Some(0), 0.5).unwrap().local[id].translation[0];
        for (blend, v) in [(Blend::Additive, 0.04), (Blend::Override, 0.12)] {
            let layer = p
                .edit_layer(
                    p.revision,
                    LayerEdit {
                        blend: Some(blend),
                        weight: Some(0.5),
                        ..Default::default()
                    },
                )
                .unwrap();
            p.set_curves(
                p.revision,
                layer,
                vec![Curve {
                    node_id: id,
                    axis: 0,
                    channel: Channel::Translation,
                    bounded: false,
                    keys: vec![key(0., v, Mode::Linear)],
                }],
            )
            .unwrap();
        }
        assert!((value(&p) - ((raw + 0.02) * 0.5 + 0.06)).abs() < 1e-5);
        p.edit_layer(
            p.revision,
            LayerEdit {
                layer_id: Some(1),
                index: Some(0),
                ..Default::default()
            },
        )
        .unwrap();
        assert!((value(&p) - (raw * 0.5 + 0.08)).abs() < 1e-5);
        p.edit_layer(
            p.revision,
            LayerEdit {
                layer_id: Some(1),
                mask: Some(vec![6]),
                ..Default::default()
            },
        )
        .unwrap();
        assert!((value(&p) - (raw + 0.02)).abs() < 1e-5);
        let dup = p
            .edit_layer(
                p.revision,
                LayerEdit {
                    layer_id: Some(0),
                    duplicate: true,
                    ..Default::default()
                },
            )
            .unwrap();
        assert!((value(&p) - (raw + 0.02)).abs() < 1e-5);
        p.edit_layer(
            p.revision,
            LayerEdit {
                layer_id: Some(dup),
                remove: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(p.stack().unwrap().layers.len(), 2);
    }
}
