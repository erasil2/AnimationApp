use crate::core::Rig;
use anyhow::{Result, ensure};
use glam::Vec3;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Clone, Serialize, Deserialize)]
pub struct Part {
    pub vertices: Vec<Vec3>,
    pub triangles: Vec<[usize; 3]>,
    pub color: [f32; 3],
}
#[derive(Clone, Copy, Serialize, Deserialize)]
pub enum Mount {
    Node(usize),
    Surface {
        surface: usize,
        triangle: usize,
        weights: Vec3,
    },
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Prop {
    #[serde(default)]
    pub mass_kg: f32,
    #[serde(default)]
    pub mass_center: Vec3,
    pub name: String,
    pub parts: Arc<Vec<Part>>,
    pub mount: Mount,
    pub offset: [f32; 3],
    pub degrees: [f32; 3],
    pub scale: f32,
}

impl Prop {
    pub fn validate(&self, rig: &Rig) -> Result<()> {
        ensure!(
            self.scale > 0.
                && self.scale.is_finite()
                && Vec3::from(self.offset).is_finite()
                && Vec3::from(self.degrees).is_finite(),
            "Invalid prop transform"
        );
        ensure!(
            (0.0..=100000.).contains(&self.mass_kg)
                && self.mass_center.is_finite()
                && self.mass_center.abs().max_element() < 1e5,
            "Invalid prop mass"
        );
        match self.mount {
            Mount::Node(i) => ensure!(i < rig.nodes.len(), "Unknown socket"),
            Mount::Surface {
                surface,
                triangle,
                weights,
            } => ensure!(
                rig.surfaces
                    .get(surface)
                    .is_some_and(|s| triangle < s.triangles.len())
                    && weights.min_element() >= -1e-4
                    && (weights.element_sum() - 1.).abs() < 0.001,
                "Invalid attachment point"
            ),
        }
        ensure!(!self.parts.is_empty(), "No mesh in asset");
        for p in self.parts.iter() {
            ensure!(
                p.vertices.iter().all(|v| v.is_finite())
                    && p.triangles.iter().flatten().all(|i| *i < p.vertices.len())
                    && !p.triangles.is_empty(),
                "Invalid prop geometry"
            );
        }
        Ok(())
    }
}

mod transforms {
    use super::*;
    use crate::core::Pose;
    use glam::{EulerRot, Mat4, Quat};

    impl Mount {
        pub fn matrix(self, rig: &Rig, pose: &Pose) -> Mat4 {
            match self {
                Self::Node(id) => pose.world[id],
                Self::Surface {
                    surface,
                    triangle,
                    weights,
                } => {
                    let s = &rig.surfaces[surface];
                    let positions = rig.display_positions(s, pose);
                    let [a, b, c] = s.triangles[triangle].map(|id| positions[id]);
                    let origin = a * weights.x + b * weights.y + c * weights.z;
                    let x = (b - a).normalize_or_zero();
                    let z = x.cross(c - a).normalize_or_zero();
                    if z.length_squared() < 0.5 {
                        return Mat4::from_translation(origin);
                    }
                    Mat4::from_cols(
                        x.extend(0.),
                        z.cross(x).extend(0.),
                        z.extend(0.),
                        origin.extend(1.),
                    )
                }
            }
        }
    }

    impl Prop {
        pub fn matrix(&self, rig: &Rig, pose: &Pose) -> Mat4 {
            let [x, y, z] = self.degrees.map(f32::to_radians);
            self.mount.matrix(rig, pose)
                * Mat4::from_scale_rotation_translation(
                    Vec3::splat(self.scale),
                    Quat::from_euler(EulerRot::XYZ, x, y, z),
                    self.offset.into(),
                )
        }
    }
    impl Prop {
        pub fn new(name: String, parts: Vec<Part>, node: usize) -> Self {
            Self {
                name,
                parts: Arc::new(parts),
                mass_kg: 0.,
                mass_center: Vec3::ZERO,
                mount: Mount::Node(node),
                offset: [0.; 3],
                degrees: [0.; 3],
                scale: 1.,
            }
        }
        pub fn load(path: &std::path::Path, node: usize) -> Result<Self> {
            let asset = crate::import::asset(path)?;
            let mut matrices = vec![Mat4::IDENTITY; asset.nodes.len()];
            for &id in &asset.order {
                let n = &asset.nodes[id];
                matrices[id] =
                    n.parent.map_or(Mat4::IDENTITY, |parent| matrices[parent]) * n.matrix;
            }
            let parts = asset
                .surfaces
                .into_iter()
                .map(|s| Part {
                    vertices: s
                        .positions
                        .into_iter()
                        .map(|p| matrices[s.node].transform_point3(p))
                        .collect(),
                    triangles: s.triangles,
                    color: s.color,
                })
                .collect();
            Ok(Self::new(asset.name, parts, node))
        }

        pub fn sword(node: usize) -> Self {
            // Grip origin is the palm. The blade points along the socket's positive Y axis.
            let section = |bottom: f32, top: f32, base: f32, tip: f32, depth: f32, color| {
                let mut vertices = Vec::new();
                for (y, r) in [(bottom, base), (top, tip)] {
                    for (x, z) in [(-r, 0.), (0., depth), (r, 0.), (0., -depth)] {
                        vertices.push(Vec3::new(x, y, z));
                    }
                }
                let mut triangles = vec![[0, 1, 2], [0, 2, 3], [4, 6, 5], [4, 7, 6]];
                for i in 0..4 {
                    let j = (i + 1) % 4;
                    triangles.extend([[i, j, i + 4], [i + 4, j, j + 4]]);
                }
                Part {
                    vertices,
                    triangles,
                    color,
                }
            };
            let gold = [1., 0.49, 0.075];
            let steel = [0.7, 0.87, 1.];
            Self::new(
                "Sword".into(),
                vec![
                    section(-0.125, 0.105, 0.024, 0.024, 0.025, [0.21, 0.07, 0.02]),
                    section(-0.16, -0.104, 0.036, 0.031, 0.035, gold),
                    section(0.09, 0.135, 0.158, 0.118, 0.046, gold),
                    section(0.135, 0.78, 0.052, 0.033, 0.017, steel),
                    section(0.78, 0.916, 0.033, 0.0001, 0.017, steel),
                ],
                node,
            )
        }
    }
}
