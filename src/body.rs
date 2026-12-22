//! Clip-level whole-body controls. Quantities are in world metres, seconds and kilograms.
use crate::core::{EditState, Pose, Project, Rig};
use anyhow::{Context, Result, ensure};
use glam::{Mat4, Quat, Vec2, Vec3};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

mod control;
mod solve;
pub use control::{Change, ContactRequest};

#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Body {
    pub enabled: bool,
    pub pelvis: usize,
    pub spine: Option<usize>,
    pub travel_m: f32,
    pub lean_deg: f32,
    pub contacts: Vec<Contact>,
    pub shifts: Vec<Shift>,
}
#[derive(Clone, Copy, Serialize, Deserialize, Debug)]
pub struct Contact {
    pub node_id: usize,
    pub from_seconds: f32,
    pub to_seconds: f32,
    pub ramp_seconds: f32,
    pub target_m: Vec3,
    pub rotation: Option<Quat>,
    pub normal: Vec3,
    pub support: bool,
    pub point_m: Vec3,
}
#[derive(Clone, Copy, Serialize, Deserialize, Debug)]
pub struct Shift {
    pub time_seconds: f32,
    pub target_xz_m: Vec2,
}

pub fn rotation(m: Mat4) -> Quat {
    let q = m.to_scale_rotation_translation().1;
    if q.is_finite() && q.length_squared() > 0.000001 {
        q.normalize()
    } else {
        Quat::IDENTITY
    }
}
fn smooth(x: f32) -> f32 {
    let u = x.clamp(0., 1.);
    u * u * (3. - 2. * u)
}
impl Contact {
    pub fn weight(&self, t: f32) -> f32 {
        let gap = (self.from_seconds - t).max(t - self.to_seconds);
        if gap <= 0. {
            1.
        } else if self.ramp_seconds > 0. {
            smooth(1. - gap / self.ramp_seconds)
        } else {
            0.
        }
    }
}
pub fn ancestor(rig: &Rig, root: usize, mut i: usize) -> bool {
    loop {
        if i == root {
            return true;
        }
        let Some(parent) = rig.nodes[i].parent else {
            return false;
        };
        i = parent;
    }
}
impl Body {
    pub fn suggested(rig: &Rig, state: &EditState) -> Option<Self> {
        let find = |name: &str| rig.nodes.iter().position(|n| n.joint && n.name == name);
        let mut pelvis = find("LowerTorso")
            .or_else(|| find("Hips"))
            .or_else(|| find("Torso"));
        if pelvis.is_none() {
            let roots: Vec<_> = state
                .chains
                .iter()
                .filter(|c| c.enabled)
                .map(|c| c.root_id)
                .collect();
            pelvis = rig.order.iter().rev().copied().find(|&i| {
                rig.nodes[i].joint
                    && !roots.is_empty()
                    && roots.iter().all(|&r| r != i && ancestor(rig, i, r))
            });
        }
        let pelvis = pelvis?;
        let spine = find("UpperTorso")
            .or_else(|| find("Spine"))
            .filter(|&i| i != pelvis && ancestor(rig, pelvis, i));
        Some(Self {
            enabled: false,
            pelvis,
            spine,
            travel_m: 0.25,
            lean_deg: 25.,
            contacts: vec![],
            shifts: vec![],
        })
    }
    pub fn target(&self, t: f32) -> Option<Vec2> {
        let i = self.shifts.partition_point(|k| k.time_seconds < t);
        if i == 0 {
            return self.shifts.first().map(|s| s.target_xz_m);
        }
        let a = self.shifts[i - 1];
        Some(if let Some(b) = self.shifts.get(i) {
            a.target_xz_m.lerp(
                b.target_xz_m,
                smooth((t - a.time_seconds) / (b.time_seconds - a.time_seconds)),
            )
        } else {
            a.target_xz_m
        })
    }
    pub fn contact(&self, node: usize, t: f32) -> Option<&Contact> {
        self.contacts
            .iter()
            .find(|c| c.node_id == node && c.weight(t) > 0.)
    }
    pub fn validate(&self, rig: &Rig, state: &EditState, clip: usize) -> Result<()> {
        let duration = state.clips.get(clip).context("Unknown body clip")?.duration;
        let valid = |i| {
            rig.nodes
                .get(i)
                .is_some_and(|n: &crate::core::Node| n.joint)
                && !state.chains.iter().any(|c| c.joints().contains(&i))
        };
        ensure!(
            valid(self.pelvis)
                && self
                    .spine
                    .is_none_or(|s| valid(s) && s != self.pelvis && ancestor(rig, self.pelvis, s)),
            "Choose a pelvis and optional descendant spine outside limb chains"
        );
        ensure!(
            (0.0..=10.).contains(&self.travel_m) && (0.0..=85.).contains(&self.lean_deg),
            "Invalid pelvis travel or spine angle"
        );
        let mut previous = None;
        for s in &self.shifts {
            ensure!(
                (0.0..=duration).contains(&s.time_seconds)
                    && s.target_xz_m.is_finite()
                    && s.target_xz_m.abs().max_element() < 1e6
                    && previous.is_none_or(|t| s.time_seconds > t),
                "Invalid balance key"
            );
            previous = Some(s.time_seconds);
        }
        let mut ends = BTreeMap::new();
        for c in &self.contacts {
            ensure!(
                state.chains.iter().any(|v| v.enabled
                    && v.tip_id == c.node_id
                    && ancestor(rig, self.pelvis, v.root_id)),
                "Contact needs an enabled IK tip under this pelvis. Release it before removing the chain."
            );
            ensure!(
                (0.0..=duration).contains(&c.from_seconds)
                    && (c.from_seconds..=duration).contains(&c.to_seconds)
                    && (0.0..=duration).contains(&c.ramp_seconds),
                "Invalid contact interval"
            );
            ensure!(
                c.target_m.is_finite()
                    && c.point_m.is_finite()
                    && c.point_m.abs().max_element() < 1e6
                    && c.rotation.is_none_or(|q| q.is_normalized())
                    && c.normal.is_normalized(),
                "Invalid contact transform"
            );
            if let Some((end, ramp)) = ends.insert(c.node_id, (c.to_seconds, c.ramp_seconds)) {
                ensure!(
                    end < c.from_seconds && end + ramp <= c.from_seconds - c.ramp_seconds,
                    "Overlapping contact intervals or ramps on one joint"
                );
            }
        }
        Ok(())
    }
}

pub fn mass(rig: &Rig, state: &EditState, i: usize) -> f32 {
    *state
        .masses
        .get(&i)
        .unwrap_or(&match rig.nodes[i].name.as_str() {
            "HumanoidRootPart" => 0.,
            "LowerTorso" => 12.,
            "UpperTorso" => 20.,
            "Head" => 5.,
            "LeftUpperLeg" | "RightUpperLeg" => 7.,
            "LeftLowerLeg" | "RightLowerLeg" => 3.5,
            "LeftFoot" | "RightFoot" => 1.,
            "LeftUpperArm" | "RightUpperArm" => 2.5,
            "LeftLowerArm" | "RightLowerArm" => 1.8,
            "LeftHand" | "RightHand" => 0.7,
            _ => 1.,
        })
}
fn center(rig: &Rig, state: &EditState, pose: &Pose) -> (Vec3, f32) {
    let mut sum = Vec3::ZERO;
    let mut kg = 0.;
    for (i, _) in rig.nodes.iter().enumerate().filter(|(_, n)| n.joint) {
        let m = mass(rig, state, i);
        sum += pose.world[i].transform_point3(rig.colliders[i].center) * m;
        kg += m;
    }
    for prop in state.props.iter().filter(|v| v.mass_kg > 0.) {
        sum += prop.matrix(rig, pose).transform_point3(prop.mass_center) * prop.mass_kg;
        kg += prop.mass_kg;
    }
    (sum / kg.max(1e-8), kg)
}

#[derive(Serialize)]
pub struct Status {
    pub node_id: usize,
    pub support: bool,
    pub target_m: Vec3,
    pub actual_m: Vec3,
    pub residual_m: f32,
    pub rotation_error_deg: Option<f32>,
    pub point_m: Vec3,
    pub normal: Vec3,
}
#[derive(Serialize)]
pub struct Balance {
    pub time_seconds: f32,
    pub center_m: Vec3,
    pub mass_kg: f32,
    pub target_xz_m: Option<Vec2>,
    pub target_error_m: Option<f32>,
    pub support_xz_m: Vec<Vec2>,
    pub margin_m: Option<f32>,
    pub contacts: Vec<Status>,
}

fn hull(mut pts: Vec<Vec2>) -> Vec<Vec2> {
    pts.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
    pts.dedup();
    if pts.len() < 3 {
        return pts;
    }
    let mut poly: Vec<Vec2> = Vec::new();
    for _ in 0..2 {
        let start = poly.len();
        for &p in &pts {
            while poly.len() >= start + 2 {
                let i = poly.len() - 1;
                if (poly[i] - poly[i - 1]).perp_dot(p - poly[i]) > 0. {
                    break;
                }
                poly.pop();
            }
            poly.push(p);
        }
        poly.pop();
        pts.reverse();
    }
    poly
}
pub fn balance(rig: &Rig, state: &EditState, clip: Option<usize>, t: f32, pose: &Pose) -> Balance {
    let body = clip
        .and_then(|id| state.bodies.get(&id))
        .filter(|b| b.enabled);
    let (center_m, mass_kg) = center(rig, state, pose);
    let xz = Vec2::new(center_m.x, center_m.z);
    let target_xz_m = body.and_then(|b| b.target(t));
    let mut pts = vec![];
    let mut contacts = vec![];
    for c in body
        .into_iter()
        .flat_map(|b| &b.contacts)
        .filter(|c| c.from_seconds <= t && t <= c.to_seconds)
    {
        let m = pose.world[c.node_id];
        let actual = m.w_axis.truncate();
        let err = c.rotation.map(|q| {
            let d = q.inverse() * rotation(m);
            2. * d.xyz().length().atan2(d.w.abs()).to_degrees()
        });
        let residual = actual.distance(c.target_m);
        if c.support && residual <= 0.005 && err.is_none_or(|v| v <= 1.) {
            let part = rig.colliders[c.node_id];
            for x in [-1., 1.] {
                for z in [-1., 1.] {
                    let pt = m.transform_point3(part.center + Vec3::new(x, -1., z) * part.half);
                    pts.push(Vec2::new(pt.x, pt.z));
                }
            }
        }
        contacts.push(Status {
            node_id: c.node_id,
            support: c.support,
            target_m: c.target_m,
            actual_m: actual,
            residual_m: residual,
            rotation_error_deg: err,
            point_m: c.point_m,
            normal: c.normal,
        });
    }
    let support_xz_m = hull(pts);
    let n = support_xz_m.len();
    let margin_m = (n >= 3).then(|| {
        (0..n)
            .map(|i| {
                let u = support_xz_m[i];
                (support_xz_m[(i + 1) % n] - u)
                    .normalize_or_zero()
                    .perp_dot(xz - u)
            })
            .fold(f32::INFINITY, f32::min)
    });
    Balance {
        time_seconds: t,
        center_m,
        mass_kg,
        target_xz_m,
        target_error_m: target_xz_m.map(|v| v.distance(xz)),
        support_xz_m,
        margin_m,
        contacts,
    }
}

// Shared overlay for egui and the CPU preview. XZ is the horizontal support plane.
impl Balance {
    pub fn lines(&self, mut line: impl FnMut(Vec3, Vec3, [u8; 3], i32)) {
        let mint = [65, 225, 192];
        let gold = [255, 194, 74];
        let bad = [255, 90, 112];
        let y = self
            .contacts
            .iter()
            .filter(|c| c.support)
            .map(|c| c.point_m.y)
            .reduce(f32::min)
            .unwrap_or(0.);
        let flat = |v: Vec2| Vec3::new(v.x, y, v.y);
        let base = Vec3::new(self.center_m.x, y, self.center_m.z);
        let color = if self.margin_m.is_some_and(|m| m < 0.) {
            bad
        } else {
            mint
        };
        for (i, &v) in self.support_xz_m.iter().enumerate() {
            line(
                flat(v),
                flat(self.support_xz_m[(i + 1) % self.support_xz_m.len()]),
                color,
                1,
            );
        }
        line(self.center_m, base, gold, 1);
        line(self.center_m, self.center_m, gold, 5);
        line(base, base, color, 3);
        if let Some(v) = self.target_xz_m {
            let goal = flat(v);
            line(goal, goal, [193, 137, 255], 3);
        }
        for c in &self.contacts {
            let col = if c.residual_m > 0.005 || c.rotation_error_deg.is_some_and(|d| d > 1.) {
                bad
            } else {
                mint
            };
            let p = c.point_m;
            line(c.actual_m, p, col, 1);
            line(p, p, col, 4);
            line(p, p + c.normal * 0.11, col, 1);
            let x = c.normal.any_orthonormal_vector() * 0.085;
            let z = c.normal.cross(x);
            let corners = [p - x - z, p + x - z, p + x + z, p - x + z];
            for k in 0..4 {
                line(corners[k], corners[(k + 1) % 4], col, 1);
            }
        }
    }
}

impl Project {
    pub fn body_times(&self) -> Vec<f32> {
        let mut times = Vec::new();
        if let Some(b) = self
            .clip_id
            .and_then(|id| self.content.bodies.get(&id))
            .filter(|b| b.enabled)
        {
            times.extend(b.shifts.iter().map(|k| k.time_seconds));
            for pin in &b.contacts {
                times.extend([pin.from_seconds, pin.to_seconds]);
            }
            times.sort_by(f32::total_cmp);
            times.dedup();
        }
        times
    }
}
