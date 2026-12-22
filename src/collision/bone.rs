//! Bone-local collision volumes. Dimensions are full sizes in rig-local studs.
use super::{EPS, Hull, STUD};
use crate::core::{EditState, Node, Project, Rig};
use anyhow::{Result, ensure};
use glam::{Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Auto,
    Box,
    Ellipsoid,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hitbox {
    pub part: usize,
    pub shape: Kind,
    #[serde(default)]
    pub child: Option<usize>,
    #[serde(default)]
    pub thickness_studs: Option<f32>,
    #[serde(default)]
    pub depth_studs: Option<f32>,
    #[serde(default)]
    pub length_studs: Option<f32>,
    #[serde(default)]
    pub offset_studs: Vec3,
}

pub fn bone_tips(nodes: &[Node]) -> Vec<Vec<(usize, Vec3)>> {
    let mut tips = vec![Vec::new(); nodes.len()];
    for (i, node) in nodes.iter().enumerate().filter(|(_, n)| n.joint) {
        let mut end = node.matrix.w_axis.truncate();
        let mut parent = node.parent;
        while let Some(id) = parent {
            let n = &nodes[id];
            if n.joint {
                if end.is_finite() && end.length() > EPS {
                    tips[id].push((i, end));
                }
                break;
            }
            end = n.matrix.transform_point3(end);
            parent = n.parent;
        }
    }
    for group in &mut tips {
        group.sort_by(|a, b| b.1.length_squared().total_cmp(&a.1.length_squared()));
    }
    tips
}
impl Hitbox {
    pub fn auto(part: usize) -> Self {
        Self {
            part,
            shape: Kind::Auto,
            child: None,
            thickness_studs: None,
            depth_studs: None,
            length_studs: None,
            offset_studs: Vec3::ZERO,
        }
    }
    pub fn validate(self, rig: &Rig) -> Result<()> {
        ensure!(
            rig.nodes.get(self.part).is_some_and(|n| n.joint),
            "Unknown hitbox joint"
        );
        ensure!(
            self.child
                .is_none_or(|id| rig.bone_tips[self.part].iter().any(|v| v.0 == id)),
            "Select a nonzero child bone"
        );
        ensure!(
            self.offset_studs.is_finite() && self.offset_studs.abs().max_element() <= 100000.,
            "Invalid hitbox offset"
        );
        for size in [self.thickness_studs, self.depth_studs, self.length_studs]
            .into_iter()
            .flatten()
        {
            ensure!(
                (0.001..=100000.).contains(&size),
                "Hitbox dimensions must be 0.001..100000 studs"
            );
        }
        ensure!(
            self.shape == Kind::Auto || self.thickness_studs.is_some(),
            "Specify thickness_studs"
        );
        ensure!(
            self.shape != Kind::Auto || self == Self::auto(self.part),
            "Use only part and shape for auto reset"
        );
        Ok(())
    }
    pub fn tip(self, rig: &Rig) -> Option<(usize, Vec3)> {
        rig.bone_tips[self.part]
            .iter()
            .copied()
            .find(|v| self.child.is_none_or(|id| id == v.0))
    }
    // Branches default to their longest rest segment. End joints have no tail in glTF;
    // use the skinned bounds and incoming direction as their initial placement.
    fn basis(self, rig: &Rig) -> (Vec3, [Vec3; 3], f32) {
        let s = rig.colliders[self.part];
        let (center, axis, len) = if let Some((_, tip)) = self.tip(rig) {
            let axis = tip.normalize();
            let len = self.length_studs.map_or(tip.length(), |v| v * STUD);
            (axis * len * 0.5, axis, len)
        } else {
            let rest = rig.nodes[self.part].rest;
            let axis = (Quat::from_array(rest.rotation).inverse() * Vec3::from(rest.translation))
                .try_normalize()
                .unwrap_or(Vec3::Y);
            let len = self
                .length_studs
                .map_or(2. * s.half.dot(axis.abs()), |v| v * STUD);
            (s.center, axis, len)
        };
        let across = axis
            .cross(if axis.z.abs() < 0.95 {
                Vec3::Z
            } else {
                Vec3::X
            })
            .normalize();
        (
            center + self.offset_studs * STUD,
            [across, axis, across.cross(axis)],
            len,
        )
    }
    pub fn default_sizes(self, rig: &Rig) -> (f32, f32) {
        let (_, axes, len) = self.basis(rig);
        let half = rig.colliders[self.part].half;
        let thickness =
            (half.dot(axes[0].abs()).min(half.dot(axes[2].abs())) * 2.).min(len.max(0.001));
        ((thickness / STUD).clamp(0.001, 100000.), len / STUD)
    }
    pub fn world(self, rig: &Rig, m: Mat4) -> Hull {
        if self.shape == Kind::Auto {
            return rig.colliders[self.part].world(m);
        }
        let (center, [x, y, z], length) = self.basis(rig);
        let width = self
            .thickness_studs
            .unwrap_or_else(|| self.default_sizes(rig).0);
        let depth = self.depth_studs.unwrap_or(width);
        Hull {
            center: m.transform_point3(center),
            edges: [x * width * STUD, y * length, z * depth * STUD]
                .map(|v| m.transform_vector3(v * 0.5)),
            round: self.shape == Kind::Ellipsoid,
        }
    }
}
impl EditState {
    pub fn hitbox(&self, node: usize) -> Hitbox {
        self.hitboxes
            .get(&node)
            .copied()
            .unwrap_or_else(|| Hitbox::auto(node))
    }
    pub fn hull(&self, rig: &Rig, node: usize, m: Mat4) -> Hull {
        self.hitbox(node).world(rig, m)
    }
}
impl Project {
    pub fn edit_contacts(
        &mut self,
        rev: u64,
        rules: Vec<super::Setting>,
        boxes: Vec<Hitbox>,
    ) -> Result<()> {
        self.check_revision(rev)?;
        ensure!(
            !rules.is_empty() || !boxes.is_empty(),
            "Выберите части тела"
        );
        let rig = self.rig()?;
        let mut next = self.content.clone();
        let mut seen = BTreeSet::new();
        for r in rules {
            r.validate(rig)?;
            ensure!(seen.insert(r.part), "Specify each moving part once");
            next.collisions.insert(r.part, r);
        }
        seen.clear();
        for b in boxes {
            b.validate(rig)?;
            ensure!(seen.insert(b.part), "Specify each hitbox once");
            if b.shape == Kind::Auto {
                next.hitboxes.remove(&b.part);
            } else {
                next.hitboxes.insert(b.part, b);
            }
        }
        self.commit(next);
        Ok(())
    }
}
impl Hull {
    pub fn wire(self, mut line: impl FnMut(Vec3, Vec3)) {
        if self.round {
            for axis in 0..3 {
                let a = self.edges[(axis + 1) % 3];
                let b = self.edges[(axis + 2) % 3];
                let mut prev = self.center + a;
                for i in 1..=40 {
                    let (s, c) = (std::f32::consts::TAU * i as f32 / 40.).sin_cos();
                    let pt = self.center + a * c + b * s;
                    line(prev, pt);
                    prev = pt;
                }
            }
        } else {
            for i in 0..3 {
                for a in [-1., 1.] {
                    for b in [-1., 1.] {
                        let center =
                            self.center + self.edges[(i + 1) % 3] * a + self.edges[(i + 2) % 3] * b;
                        line(center - self.edges[i], center + self.edges[i]);
                    }
                }
            }
        }
    }
}
