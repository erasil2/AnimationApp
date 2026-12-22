use std::{borrow::Cow, collections::BTreeSet};

use anyhow::{Context, Result, ensure};
use glam::Quat;
use gltf::binary::{Glb, Header};
use serde_json::{Value, json};

use crate::core::{ExportSnapshot, Rig};

use super::{ClipPlan, Profile};

pub(super) const MAX_NODE_SAMPLES: usize = 2_000_000;

pub struct BakeResult {
    pub animation: Value,
    pub limited_samples: usize,
    pub animated_nodes: usize,
}

pub struct Document {
    json: Value,
    bin: Vec<u8>,
    attachments: Vec<(usize, usize)>,
}

#[derive(Default)]
struct Motion {
    translations: Vec<[f32; 3]>,
    rotations: Vec<[f32; 4]>,
    scales: Vec<[f32; 3]>,
}

impl Document {
    pub fn new(source: &[u8]) -> Result<Self> {
        let glb = Glb::from_slice(source).context("Invalid source GLB")?;
        let mut json: Value =
            serde_json::from_slice(&glb.json).context("Invalid source GLB JSON")?;
        json.as_object_mut()
            .context("Invalid GLB root object")?
            .remove("animations");

        let bin = glb.bin.as_deref().unwrap_or_default();
        let buffers = json.get("buffers").and_then(Value::as_array);
        ensure!(
            buffers.is_none_or(|buffers| buffers.len() <= 1),
            "Baking requires a single embedded GLB buffer"
        );
        let used = buffers
            .and_then(|buffers| buffers.first())
            .map(|buffer| {
                buffer["byteLength"]
                    .as_u64()
                    .context("Invalid embedded buffer length")
            })
            .transpose()?
            .unwrap_or(0);
        let used = usize::try_from(used)?;
        ensure!(used <= bin.len(), "Truncated GLB source buffer");
        Ok(Self {
            json,
            bin: bin[..used].to_vec(),
            attachments: vec![],
        })
    }

    pub fn bake(
        &mut self,
        source: &ExportSnapshot,
        plan: &ClipPlan,
        profile: Profile,
        requested_fps: u32,
    ) -> Result<BakeResult> {
        let clip = source.clip(plan.clip_id)?;
        let mut nodes = animated_nodes(&source.rig, clip.tracks.iter().map(|track| track.node));
        nodes.extend(self.attachments.iter().map(|a| a.0));
        let count = plan.samples;
        ensure!(
            count <= MAX_NODE_SAMPLES / nodes.len().max(1),
            "Clip {} has too many bone samples; lower the bake FPS or shorten the clip",
            clip.name
        );
        let times = source_times(plan, profile, requested_fps);
        let encoded: Vec<_> = if profile == Profile::Blender {
            times.clone()
        } else {
            // Blender imports a staging GLB at the nominal rate. The FBX timing
            // metadata maps these integer frames back to the exact source duration.
            (0..count)
                .map(|index| (index as f64 / f64::from(requested_fps)) as f32)
                .collect()
        };
        ensure!(
            times.windows(2).all(|pair| pair[0] < pair[1])
                && encoded.windows(2).all(|pair| pair[0] < pair[1]),
            "Clip timestamps cannot be represented at this sample rate"
        );

        let mut tracks: Vec<_> = nodes
            .iter()
            .map(|_| Motion {
                translations: Vec::with_capacity(count),
                rotations: Vec::with_capacity(count),
                scales: Vec::with_capacity(count),
            })
            .collect();
        let mut limited_samples = 0;
        for &time in &times {
            let pose = source
                .pose(plan.clip_id, time)
                .with_context(|| format!("Could not bake {} at {time:.6} s", clip.name))?;
            for result in &pose.ik {
                ensure!(
                    result.status != "unsupported_pose",
                    "Clip {} at {time:.6} s: IK chain {}: {}",
                    clip.name,
                    result.chain_id,
                    result.detail.as_deref().unwrap_or(result.status)
                );
            }
            for result in &pose.appendages {
                ensure!(
                    result.status != "unsupported_pose",
                    "Clip {} at {time:.6} s: creature controller {}: {}",
                    clip.name,
                    result.controller_id,
                    result.detail.as_deref().unwrap_or(result.status)
                );
            }
            if pose.ik.iter().any(|result| result.status == "limited")
                || pose
                    .appendages
                    .iter()
                    .any(|result| result.status == "limited")
            {
                limited_samples += 1;
            }
            for (&node_id, track) in nodes.iter().zip(&mut tracks) {
                let transform = if node_id < pose.local.len() {
                    pose.local[node_id]
                } else {
                    let (index, &(_, parent)) = self
                        .attachments
                        .iter()
                        .enumerate()
                        .find(|(_, a)| a.0 == node_id)
                        .context("Missing attachment")?;
                    let matrix = pose.world[parent].inverse()
                        * source.content.props[index].matrix(&source.rig, &pose);
                    ensure!(
                        matrix.is_finite() && matrix.determinant().abs() > 1e-20,
                        "Invalid prop transform"
                    );
                    let (scale, rotation, pos) = matrix.to_scale_rotation_translation();
                    crate::core::LocalTransform {
                        translation: pos.into(),
                        rotation: rotation.to_array(),
                        scale: scale.into(),
                    }
                };
                let quaternion = Quat::from_array(transform.rotation).normalize();
                ensure!(
                    quaternion.is_finite(),
                    "Invalid baked rotation on node {node_id} at {time:.6} s"
                );
                let rotation = if track
                    .rotations
                    .last()
                    .is_some_and(|q| Quat::from_array(*q).dot(quaternion) < 0.0)
                {
                    (-quaternion).to_array()
                } else {
                    quaternion.to_array()
                };
                track.rotations.push(rotation);
                track.translations.push(transform.translation);
                track.scales.push(transform.scale);
            }
        }

        let time = self.accessor(count, "SCALAR", encoded.iter().copied())?;
        let accessor = &mut array(&mut self.json, "accessors")?[time];
        accessor["min"] = json!([encoded[0]]);
        accessor["max"] = json!([encoded[count - 1]]);
        let mut samplers = Vec::with_capacity(nodes.len() * 3);
        let mut channels = Vec::with_capacity(nodes.len() * 3);
        for (&id, track) in nodes.iter().zip(&tracks) {
            if id < source.rig.nodes.len() {
                self.use_trs(&source.rig, id)?;
            }
            let translation =
                self.accessor(count, "VEC3", track.translations.iter().flatten().copied())?;
            let rotation =
                self.accessor(count, "VEC4", track.rotations.iter().flatten().copied())?;
            let scale = self.accessor(count, "VEC3", track.scales.iter().flatten().copied())?;
            for (path, output) in [
                ("translation", translation),
                ("rotation", rotation),
                ("scale", scale),
            ] {
                channels.push(json!({"sampler":samplers.len(),"target":{"node":id,"path":path}}));
                samplers.push(json!({"input":time,"output":output,"interpolation":"LINEAR"}));
            }
        }
        Ok(BakeResult {
            animation: json!({"name":clip.name,"samplers":samplers,"channels":channels}),
            limited_samples,
            animated_nodes: nodes.len(),
        })
    }

    fn use_trs(&mut self, rig: &Rig, id: usize) -> Result<()> {
        let node = array(&mut self.json, "nodes")?
            .get_mut(id)
            .context("Unknown GLB node")?;
        let object = node.as_object_mut().context("Invalid GLB node")?;
        if object.contains_key("matrix") {
            let node = &rig.nodes[id];
            let rest = node.rest;
            ensure!(
                rest.matrix().abs_diff_eq(node.matrix, 0.0001),
                "Node {} has a bind matrix that cannot be written as animation TRS",
                node.name
            );
            object.remove("matrix");
            object.insert("translation".into(), json!(rest.translation));
            object.insert("rotation".into(), json!(rest.rotation));
            object.insert("scale".into(), json!(rest.scale));
        }
        Ok(())
    }

    fn accessor(
        &mut self,
        count: usize,
        element: &str,
        values: impl Iterator<Item = f32>,
    ) -> Result<usize> {
        self.bin.resize(self.bin.len().next_multiple_of(4), 0);
        let offset = self.bin.len();
        for value in values {
            ensure!(
                value.is_finite(),
                "A baked transform has a nonfinite component"
            );
            self.bin.extend_from_slice(&value.to_le_bytes());
        }
        let length = self.bin.len() - offset;
        let views = array(&mut self.json, "bufferViews")?;
        let view = views.len();
        views.push(json!({"buffer":0,"byteOffset":offset,"byteLength":length}));
        let accessors = array(&mut self.json, "accessors")?;
        let id = accessors.len();
        accessors
            .push(json!({"bufferView":view,"componentType":5126,"count":count,"type":element}));
        Ok(id)
    }

    pub fn finish(mut self, animations: Vec<Value>) -> Result<Vec<u8>> {
        if !animations.is_empty() {
            self.json["animations"] = Value::Array(animations);
        }
        if !self.bin.is_empty() {
            let buffers = array(&mut self.json, "buffers")?;
            if let Some(buffer) = buffers.first_mut() {
                buffer["byteLength"] = json!(self.bin.len());
            } else {
                buffers.push(json!({"byteLength":self.bin.len()}));
            }
        }
        let json = serde_json::to_vec(&self.json)?;
        ensure!(
            (json.len() as u64) + (self.bin.len() as u64) + 64 < u64::from(u32::MAX),
            "The baked scene exceeds the GLB size limit"
        );
        Glb {
            header: Header {
                magic: *b"glTF",
                version: 2,
                length: 0,
            },
            json: Cow::Owned(json),
            bin: (!self.bin.is_empty()).then_some(Cow::Owned(self.bin)),
        }
        .to_vec()
        .context("Could not encode baked GLB")
    }
}

fn array<'a>(json: &'a mut Value, name: &str) -> Result<&'a mut Vec<Value>> {
    json.as_object_mut()
        .context("Invalid GLB root object")?
        .entry(name)
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .with_context(|| format!("Invalid GLB {name} array"))
}

pub(super) fn animated_nodes(rig: &Rig, originals: impl Iterator<Item = usize>) -> BTreeSet<usize> {
    let mut nodes = BTreeSet::new();
    for id in rig
        .nodes
        .iter()
        .enumerate()
        .filter_map(|(id, node)| node.joint.then_some(id))
        .chain(originals)
    {
        let mut current = Some(id);
        while let Some(id) = current {
            if !nodes.insert(id) {
                break;
            }
            current = rig.nodes[id].parent;
        }
    }
    nodes
}

fn source_times(plan: &ClipPlan, profile: Profile, requested_fps: u32) -> Vec<f32> {
    (0..plan.samples)
        .map(|index| {
            if index + 1 == plan.samples {
                plan.duration_seconds
            } else if profile == Profile::Blender {
                (index as f64 / f64::from(requested_fps)) as f32
            } else {
                (f64::from(plan.duration_seconds) * index as f64 / (plan.samples - 1) as f64) as f32
            }
        })
        .collect()
}

// A rigid primitive uses the same skin as the character. Each vertex carries
// one weight of 1. This also survives FBX pipelines that discard empty sockets.
impl Document {
    fn primitive(
        &mut self,
        part: &crate::props::Part,
        matrix: glam::Mat4,
        joint: usize,
    ) -> Result<Value> {
        use glam::Vec3;
        let mut pos = Vec::new();
        let mut normals = Vec::new();
        let mut low = Vec3::splat(f32::INFINITY);
        let mut high = -low;
        for tri in &part.triangles {
            let v = tri.map(|i| matrix.transform_point3(part.vertices[i]));
            let n = (v[1] - v[0]).cross(v[2] - v[0]).normalize_or_zero();
            for vertex in v {
                low = low.min(vertex);
                high = high.max(vertex);
                pos.extend(vertex.to_array());
                normals.extend(n.to_array());
            }
        }
        let count = pos.len() / 3;
        ensure!(count > 0, "Empty mesh");
        let positions = self.accessor(count, "VEC3", pos.into_iter())?;
        self.json["accessors"][positions]["min"] = json!(low);
        self.json["accessors"][positions]["max"] = json!(high);
        let normal = self.accessor(count, "VEC3", normals.into_iter())?;
        let weights = self.accessor(count, "VEC4", (0..count).flat_map(|_| [1., 0., 0., 0.]))?;
        let joint = u16::try_from(joint)?;
        let offset = self.bin.len();
        for _ in 0..count {
            self.bin.extend(joint.to_le_bytes());
            self.bin.extend([0; 6]);
        }
        let views = array(&mut self.json, "bufferViews")?;
        let view = views.len();
        views.push(json!({"buffer":0,"byteOffset":offset,"byteLength":8*count,"target":34962}));
        let access = array(&mut self.json, "accessors")?;
        let joints = access.len();
        access.push(json!({"bufferView":view,"componentType":5123,"count":count,"type":"VEC4"}));
        let [r, g, b] = part.color;
        let mats = array(&mut self.json, "materials")?;
        let mat = json!({"doubleSided":true,"pbrMetallicRoughness":{"baseColorFactor":[r,g,b,1.0],"metallicFactor":0.0,"roughnessFactor":0.65}});
        let material = mats.iter().position(|v| v == &mat).unwrap_or_else(|| {
            mats.push(mat);
            mats.len() - 1
        });
        Ok(
            json!({"attributes":{"POSITION":positions,"NORMAL":normal,"JOINTS_0":joints,"WEIGHTS_0":weights},"material":material}),
        )
    }
    fn mesh(&mut self, name: &str, primitives: Vec<Value>, skin: usize) -> Result<()> {
        let meshes = array(&mut self.json, "meshes")?;
        let id = meshes.len();
        meshes.push(json!({"name":name,"primitives":primitives}));
        let nodes = array(&mut self.json, "nodes")?;
        let mesh = nodes.len();
        nodes.push(json!({"mesh":id,"skin":skin,"name":name}));
        let scene = self.json["scene"].as_u64().unwrap_or(0) as usize;
        array(&mut self.json["scenes"][scene], "nodes")?.push(json!(mesh));
        Ok(())
    }
    pub fn scene(source: &ExportSnapshot) -> Result<Self> {
        use glam::Mat4;
        let rig = &source.rig;
        let mut d = Self::new(&rig.source_glb)?;
        if source.content.props.is_empty() {
            return Ok(d);
        }
        let mut world = vec![Mat4::IDENTITY; rig.nodes.len()];
        for &i in &rig.order {
            world[i] =
                rig.nodes[i].parent.map_or(Mat4::IDENTITY, |j| world[j]) * rig.nodes[i].matrix;
        }
        let rest = crate::core::Pose {
            world,
            local: vec![],
            authored: vec![],
            ik: vec![],
            appendages: vec![],
        };
        let mut binds: Vec<_> = rig.skins.iter().map(|s| s.inverse_bind.clone()).collect();
        for (i, prop) in source.content.props.iter().enumerate() {
            let (skin, parent) = match prop.mount {
                crate::props::Mount::Node(node) => {
                    let mut ancestor = Some(node);
                    let mut found = None;
                    while let Some(n) = ancestor {
                        if let Some(s) = rig.skins.iter().position(|s| s.joints.contains(&n)) {
                            found = Some((s, n));
                            break;
                        }
                        ancestor = rig.nodes[n].parent;
                    }
                    found.unwrap_or((0, rig.skins[0].joints[0]))
                }
                crate::props::Mount::Surface { surface, .. } => {
                    let s = rig.surfaces[surface].skin.unwrap_or(0);
                    (s, rig.skins[s].joints[0])
                }
            };
            let bind = prop.matrix(rig, &rest);
            let local = rest.world[parent].inverse() * bind;
            ensure!(
                local.is_finite() && bind.inverse().is_finite(),
                "Invalid bind transform for {}",
                prop.name
            );
            let (scale, rot, pos) = local.to_scale_rotation_translation();
            let names = array(&mut d.json, "nodes")?;
            let node = names.len();
            let mut name = format!(
                "Prop_{i}_{}",
                super::slug(&prop.name).chars().take(32).collect::<String>()
            );
            while names.iter().any(|n| n["name"] == name) {
                name.push('_');
            }
            names.push(
                json!({"name":name,"translation":pos,"rotation":rot.normalize(),"scale":scale}),
            );
            array(&mut names[parent], "children")?.push(json!(node));
            d.attachments.push((node, parent));
            array(&mut d.json["skins"][skin], "joints")?.push(json!(node));
            let joint = binds[skin].len();
            binds[skin].push(bind.inverse());
            let primitives = prop
                .parts
                .iter()
                .map(|p| d.primitive(p, bind, joint))
                .collect::<Result<Vec<_>>>()?;
            // Keep the rigid sections in the same skeletal mesh. Interchange
            // otherwise creates independent skeletons for the prop and body.
            let nodes = array(&mut d.json, "nodes")?;
            let body = nodes
                .iter()
                .find(|n| n["skin"] == skin && n["mesh"].is_number())
                .and_then(|n| n["mesh"].as_u64());
            if let Some(mesh) = body {
                let mut copy = d.json["meshes"][mesh as usize].clone();
                if let Some(names) = copy["extras"]["targetNames"].as_array()
                    && !names.is_empty()
                {
                    anyhow::bail!("Baking props into a morph-target mesh is unsupported");
                }
                array(&mut copy, "primitives")?.extend(primitives);
                let shared = array(&mut d.json, "nodes")?
                    .iter()
                    .any(|n| n["mesh"] == mesh && n["skin"] != skin);
                if shared {
                    let meshes = array(&mut d.json, "meshes")?;
                    let index = meshes.len();
                    meshes.push(copy);
                    for n in array(&mut d.json, "nodes")? {
                        if n["skin"] == skin && n["mesh"] == mesh {
                            n["mesh"] = json!(index);
                        }
                    }
                } else {
                    d.json["meshes"][mesh as usize] = copy;
                }
            } else {
                d.mesh(
                    &format!("Item_{i}_{}", super::slug(&prop.name)),
                    primitives,
                    skin,
                )?;
            }
        }
        for (i, mats) in binds.iter().enumerate() {
            let acc = d.accessor(
                mats.len(),
                "MAT4",
                mats.iter().flat_map(|m| m.to_cols_array()),
            )?;
            d.json["skins"][i]["inverseBindMatrices"] = json!(acc);
        }
        Ok(d)
    }
}

pub(crate) fn avatar(r15: bool) -> Result<Rig> {
    use crate::props::Part;
    use glam::{Mat4, Vec3};
    let mut d = Document {
        json: json!({"asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],"nodes":[]}),
        bin: Vec::new(),
        attachments: vec![],
    };
    let mut primitives = Vec::new();
    let mut origins: Vec<Vec3> = Vec::new();
    let mut bone = |name: &str,
                    parent: Option<usize>,
                    pivot: [f32; 3],
                    center: [f32; 3],
                    size: [f32; 3],
                    color: [f32; 3]|
     -> Result<usize> {
        let pivot = Vec3::from(pivot);
        let id = origins.len();
        let local = pivot - parent.map_or(Vec3::ZERO, |i| origins[i]);
        origins.push(pivot);
        let nodes = array(&mut d.json, "nodes")?;
        nodes.push(json!({"name":name,"translation":local}));
        if let Some(p) = parent {
            array(&mut nodes[p], "children")?.push(json!(id));
        }
        if size[0] > 0. {
            let half = Vec3::from(size) * 0.5;
            let vertices = (0..8)
                .map(|i| {
                    let sign = |mask| if i & mask == 0 { -1. } else { 1. };
                    Vec3::from(center) + half * Vec3::new(sign(1), sign(2), sign(4))
                })
                .collect();
            let triangles = vec![
                [0, 2, 1],
                [1, 2, 3],
                [4, 5, 6],
                [5, 7, 6],
                [0, 4, 2],
                [2, 4, 6],
                [1, 3, 5],
                [3, 7, 5],
                [0, 1, 4],
                [1, 5, 4],
                [2, 6, 3],
                [3, 6, 7],
            ];
            primitives.push(d.primitive(
                &Part {
                    vertices,
                    triangles,
                    color,
                },
                Mat4::IDENTITY,
                id,
            )?);
        }
        Ok(id)
    };
    let blue = [0.05, 0.42, 0.54];
    let dark = [0.095, 0.15, 0.25];
    let light = [0.95, 0.67, 0.34];
    let root = bone(
        "HumanoidRootPart",
        None,
        [0., 0.95, 0.],
        [0.; 3],
        [0.; 3],
        dark,
    )?;
    let pelvis = bone(
        if r15 { "LowerTorso" } else { "Torso" },
        Some(root),
        [0., 0.76, 0.],
        [0., if r15 { 0.84 } else { 1.08 }, 0.],
        [0.64, if r15 { 0.18 } else { 0.66 }, 0.34],
        blue,
    )?;
    let chest = if r15 {
        bone(
            "UpperTorso",
            Some(pelvis),
            [0., 0.94, 0.],
            [0., 1.18, 0.],
            [0.67, 0.46, 0.35],
            blue,
        )?
    } else {
        pelvis
    };
    bone(
        "Head",
        Some(chest),
        [0., 1.43, 0.],
        [0., 1.60, 0.],
        [0.38, 0.35, 0.36],
        light,
    )?;
    for (side, sign) in [("Left", -1.), ("Right", 1.)] {
        let x = sign * 0.48;
        let z = sign * 0.165;
        if r15 {
            let arm = bone(
                &format!("{side}UpperArm"),
                Some(chest),
                [x, 1.36, 0.],
                [x, 1.23, 0.],
                [0.262, 0.35, 0.31],
                blue,
            )?;
            let elbow = bone(
                &format!("{side}LowerArm"),
                Some(arm),
                [x, 1.04, 0.],
                [x, 0.90, 0.],
                [0.24, 0.28, 0.28],
                light,
            )?;
            bone(
                &format!("{side}Hand"),
                Some(elbow),
                [x, 0.74, 0.],
                [x, 0.67, 0.],
                [0.21, 0.14, 0.24],
                light,
            )?;
            let leg = bone(
                &format!("{side}UpperLeg"),
                Some(pelvis),
                [z, 0.74, 0.],
                [z, 0.58, 0.],
                [0.31, 0.31, 0.33],
                dark,
            )?;
            let knee = bone(
                &format!("{side}LowerLeg"),
                Some(leg),
                [z, 0.415, 0.],
                [z, 0.268, 0.],
                [0.30, 0.286, 0.32],
                dark,
            )?;
            bone(
                &format!("{side}Foot"),
                Some(knee),
                [z, 0.11, 0.],
                [z, 0.055, -0.055],
                [0.31, 0.11, 0.42],
                blue,
            )?;
        } else {
            bone(
                &format!("{side} Arm"),
                Some(chest),
                [x, 1.33, 0.],
                [x, 1.075, 0.],
                [0.30, 0.67, 0.33],
                light,
            )?;
            bone(
                &format!("{side} Leg"),
                Some(pelvis),
                [z, 0.74, 0.],
                [z, 0.37, 0.],
                [0.31, 0.74, 0.34],
                dark,
            )?;
        }
    }
    let joints: Vec<_> = (0..origins.len()).collect();
    let bind = d.accessor(
        joints.len(),
        "MAT4",
        origins
            .iter()
            .flat_map(|p| Mat4::from_translation(-*p).to_cols_array()),
    )?;
    d.json["skins"] = json!([{"skeleton":0,"joints":joints,"inverseBindMatrices":bind}]);
    let name = if r15 { "R15" } else { "R6" };
    d.mesh(name, primitives, 0)?;
    crate::import::load_bytes(format!("Roblox-{name}.glb"), d.finish(vec![])?)
}
