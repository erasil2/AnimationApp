use std::{
    collections::{BTreeSet, VecDeque},
    fs,
    path::Path,
};

use anyhow::{Context, Result, bail, ensure};
use glam::{Mat4, Vec3, Vec4};
use gltf::{
    Document,
    animation::util::ReadOutputs,
    mesh::{Mode, Semantic},
};

use crate::core::{Clip, Interpolation, LocalTransform, Node, Property, Rig, Skin, Surface, Track};

pub fn load(path: &Path) -> Result<Rig> {
    ensure!(
        path.extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("glb")),
        "Choose a binary glTF (.glb) exported from Blender"
    );
    let bytes = fs::read(path).with_context(|| format!("Cannot read {}", path.display()))?;
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    load_bytes(name, bytes)
}

pub fn load_bytes(name: String, bytes: Vec<u8>) -> Result<Rig> {
    parse(name, bytes, true)
}

pub fn asset(path: &Path) -> Result<Rig> {
    let bytes = fs::read(path).with_context(|| format!("Cannot read {}", path.display()))?;
    parse(
        path.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
        bytes,
        false,
    )
}
fn parse(name: String, bytes: Vec<u8>, require_skin: bool) -> Result<Rig> {
    let gltf = gltf::Gltf::from_slice(&bytes).context("Invalid glTF 2.0 file")?;
    ensure!(bytes.starts_with(b"glTF"), "Expected binary glTF (.glb)");
    let doc = &gltf.document;
    let bin = gltf.blob.as_deref().unwrap_or_default();
    for buffer in doc.buffers() {
        ensure!(
            matches!(buffer.source(), gltf::buffer::Source::Bin),
            "External geometry buffers are unsupported"
        );
        ensure!(
            buffer.length() <= bin.len(),
            "Binary glTF buffer is truncated"
        );
    }
    ensure!(
        doc.extensions_required().next().is_none(),
        "Required glTF extensions are unsupported: {}",
        doc.extensions_required().collect::<Vec<_>>().join(", ")
    );
    for view in doc.views() {
        ensure!(
            view.offset()
                .checked_add(view.length())
                .is_some_and(|end| end <= bin.len()),
            "Invalid buffer view {}",
            view.index()
        );
    }

    let mut nodes: Vec<_> = doc
        .nodes()
        .map(|node| {
            let (translation, rotation, scale) = node.transform().decomposed();
            Node {
                name: node
                    .name()
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("Node {}", node.index())),
                parent: None,
                joint: false,
                rest: LocalTransform {
                    translation,
                    rotation,
                    scale,
                },
                matrix: Mat4::from_cols_array_2d(&node.transform().matrix()),
            }
        })
        .collect();
    for node in doc.nodes() {
        for child in node.children() {
            ensure!(
                nodes[child.index()].parent.replace(node.index()).is_none(),
                "Node {} has more than one parent",
                child.index()
            );
        }
    }
    ensure!(
        nodes.iter().all(|node| node.matrix.is_finite()),
        "Invalid node transform"
    );
    let order = hierarchy_order(&nodes)?;
    let mut skins = Vec::new();
    for skin in doc.skins() {
        let joints: Vec<_> = skin
            .joints()
            .map(|joint| {
                nodes[joint.index()].joint = true;
                joint.index()
            })
            .collect();
        let inverse_bind: Vec<_> = match skin.reader(|_| Some(bin)).read_inverse_bind_matrices() {
            Some(matrices) => matrices
                .map(|matrix| Mat4::from_cols_array_2d(&matrix))
                .collect(),
            None => {
                ensure!(
                    skin.inverse_bind_matrices().is_none(),
                    "Invalid inverse bind matrices for skin {}",
                    skin.index()
                );
                vec![Mat4::IDENTITY; joints.len()]
            }
        };
        ensure!(
            joints.len() == inverse_bind.len()
                && inverse_bind.iter().all(|matrix| matrix.is_finite()),
            "Invalid inverse bind matrices for skin {}",
            skin.index()
        );
        skins.push(Skin {
            name: skin
                .name()
                .map(str::to_owned)
                .unwrap_or_else(|| format!("Skin {}", skin.index())),
            joints,
            inverse_bind,
        });
    }
    ensure!(
        !require_skin || (!skins.is_empty() && nodes.iter().any(|node| node.joint)),
        "No skinning joints found. Export a mesh with an Armature modifier from Blender."
    );

    let mut warnings = Vec::new();
    let surfaces = surfaces(doc, bin, &order, &skins, &mut warnings)?;
    let clips = clips(doc, bin, &mut warnings)?;
    if doc.textures().next().is_some() {
        warnings.push("Viewport uses base colors; textures are omitted.".into());
    }
    Ok(Rig {
        bone_tips: crate::collision::bone_tips(&nodes),
        colliders: crate::collision::shapes(&nodes, &skins, &surfaces),
        name,
        source_glb: bytes,
        nodes,
        order,
        skins,
        surfaces,
        clips,
        warnings,
    })
}

fn hierarchy_order(nodes: &[Node]) -> Result<Vec<usize>> {
    let mut queue = VecDeque::new();
    let mut children = vec![Vec::new(); nodes.len()];
    for (id, node) in nodes.iter().enumerate() {
        if let Some(parent) = node.parent {
            children[parent].push(id);
        } else {
            queue.push_back(id);
        }
    }
    let mut order = Vec::with_capacity(nodes.len());
    while let Some(id) = queue.pop_front() {
        order.push(id);
        queue.extend(children[id].iter().copied());
    }
    ensure!(order.len() == nodes.len(), "Cycle in GLB node hierarchy");
    Ok(order)
}

fn surfaces(
    doc: &Document,
    bin: &[u8],
    order: &[usize],
    skins: &[Skin],
    warnings: &mut Vec<String>,
) -> Result<Vec<Surface>> {
    let mut visible = vec![false; order.len()];
    if let Some(scene) = doc.default_scene().or_else(|| doc.scenes().next()) {
        let mut queue: Vec<_> = scene.nodes().collect();
        while let Some(node) = queue.pop() {
            if !std::mem::replace(&mut visible[node.index()], true) {
                queue.extend(node.children());
            }
        }
    } else {
        visible.fill(true);
    }
    let mut result = Vec::new();
    for node in doc.nodes().filter(|node| visible[node.index()]) {
        let Some(mesh) = node.mesh() else { continue };
        let skin = node.skin().map(|value| value.index());
        for primitive in mesh.primitives() {
            if primitive.mode() != Mode::Triangles {
                warnings.push(format!(
                    "Skipped non-triangle primitive {} in mesh {}",
                    primitive.index(),
                    mesh.index()
                ));
                continue;
            }
            if primitive.morph_targets().next().is_some() {
                warnings.push(format!(
                    "Mesh {} displays its base shape; morph targets are omitted.",
                    mesh.index()
                ));
            }
            let reader = primitive.reader(|_| Some(bin));
            let positions: Vec<_> = reader
                .read_positions()
                .context("Triangle primitive has no readable positions")?
                .map(Vec3::from_array)
                .collect();
            ensure!(
                positions.iter().all(|point| point.is_finite()),
                "Invalid mesh positions"
            );
            let indices: Vec<usize> = if let Some(indices) = reader.read_indices() {
                indices.into_u32().map(|id| id as usize).collect()
            } else {
                ensure!(primitive.indices().is_none(), "Unreadable triangle indices");
                (0..positions.len()).collect()
            };
            let (triangles, remainder) = indices.as_chunks::<3>();
            ensure!(
                remainder.is_empty() && indices.iter().all(|&id| id < positions.len()),
                "Invalid triangle indices in mesh {}",
                mesh.index()
            );
            let triangles = triangles.to_vec();
            let mut weights = Vec::new();
            if let Some(skin) = skin {
                weights = vec![Vec::new(); positions.len()];
                let sets: BTreeSet<_> = primitive
                    .attributes()
                    .filter_map(|(attribute, _)| match attribute {
                        Semantic::Joints(set) | Semantic::Weights(set) => Some(set),
                        _ => None,
                    })
                    .collect();
                ensure!(
                    sets.contains(&0),
                    "Skinned mesh {} has no JOINTS_0 and WEIGHTS_0",
                    mesh.index()
                );
                for set in sets {
                    let joints = reader
                        .read_joints(set)
                        .with_context(|| format!("Unreadable JOINTS_{set}"))?
                        .into_u16();
                    let values = reader
                        .read_weights(set)
                        .with_context(|| format!("Unreadable WEIGHTS_{set}"))?
                        .into_f32();
                    ensure!(
                        joints.len() == positions.len() && values.len() == positions.len(),
                        "Weight count differs from vertex count"
                    );
                    for ((joints, values), vertex) in joints.zip(values).zip(&mut weights) {
                        for (joint, value) in joints.into_iter().zip(values) {
                            ensure!(value.is_finite() && value >= 0.0, "Invalid vertex weight");
                            if value > 0.0 {
                                let joint = usize::from(joint);
                                ensure!(
                                    joint < skins[skin].joints.len(),
                                    "Vertex references missing joint {joint}"
                                );
                                vertex.push((joint, value));
                            }
                        }
                    }
                }
                for vertex in &mut weights {
                    let total: f32 = vertex.iter().map(|&(_, weight)| weight).sum();
                    ensure!(total.is_finite(), "Invalid sum of vertex weights");
                    for (_, weight) in vertex {
                        *weight /= total;
                    }
                }
            }
            let factor = primitive
                .material()
                .pbr_metallic_roughness()
                .base_color_factor();
            result.push(Surface {
                node: node.index(),
                skin,
                positions,
                triangles,
                weights,
                color: [factor[0], factor[1], factor[2]],
            });
        }
    }
    Ok(result)
}

fn clips(doc: &Document, bin: &[u8], warnings: &mut Vec<String>) -> Result<Vec<Clip>> {
    doc.animations()
        .map(|animation| {
            let name = animation
                .name()
                .map(str::to_owned)
                .unwrap_or_else(|| format!("Clip {}", animation.index()));
            let mut tracks = Vec::new();
            let mut duration = 0.0_f32;
            for channel in animation.channels() {
                let reader = channel.reader(|_| Some(bin));
                let times: Vec<_> = reader
                    .read_inputs()
                    .with_context(|| format!("Unreadable key times in {name}"))?
                    .collect();
                ensure!(
                    !times.is_empty()
                        && times[0] >= 0.0
                        && times.iter().all(|t| t.is_finite())
                        && times.windows(2).all(|pair| pair[0] < pair[1]),
                    "Invalid key times in {name}"
                );
                duration = duration.max(*times.last().unwrap());
                let (property, values): (Property, Vec<Vec4>) = match reader
                    .read_outputs()
                    .with_context(|| format!("Unreadable key values in {name}"))?
                {
                    ReadOutputs::Translations(values) => (
                        Property::Translation,
                        values.map(|v| Vec3::from_array(v).extend(0.0)).collect(),
                    ),
                    ReadOutputs::Rotations(values) => (
                        Property::Rotation,
                        values.into_f32().map(Vec4::from_array).collect(),
                    ),
                    ReadOutputs::Scales(values) => (
                        Property::Scale,
                        values.map(|v| Vec3::from_array(v).extend(0.0)).collect(),
                    ),
                    ReadOutputs::MorphTargetWeights(_) => {
                        warnings.push(format!("Clip {name} contains unsupported morph animation."));
                        continue;
                    }
                };
                let interpolation = match channel.sampler().interpolation() {
                    gltf::animation::Interpolation::Step => Interpolation::Step,
                    gltf::animation::Interpolation::Linear => Interpolation::Linear,
                    gltf::animation::Interpolation::CubicSpline => Interpolation::Cubic,
                };
                let stride = if matches!(interpolation, Interpolation::Cubic) {
                    3
                } else {
                    1
                };
                ensure!(
                    values.len() == times.len() * stride && values.iter().all(|v| v.is_finite()),
                    "Invalid key values in {name}"
                );
                if matches!(property, Property::Rotation)
                    && values
                        .iter()
                        .skip(stride / 2)
                        .step_by(stride)
                        .any(|q| !q.length_squared().is_finite() || q.length_squared() < 1e-12)
                {
                    bail!("Invalid rotation key in {name}");
                }
                tracks.push(Track {
                    node: channel.target().node().index(),
                    property,
                    interpolation,
                    times,
                    values,
                });
            }
            Ok(Clip {
                name,
                duration,
                tracks,
            })
        })
        .collect()
}
