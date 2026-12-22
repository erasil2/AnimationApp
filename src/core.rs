use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock},
};

use anyhow::{Context, Result, ensure};
use glam::{Mat4, Quat, Vec3, Vec4};
use serde::{Deserialize, Serialize};

use crate::{
    appendage::{Controller, Edit as AppendageEdit, Preset, Status as AppendageStatus, Values},
    ik::{Chain, ChainSetup, Goal, IkResult},
    keys::{KeyOperation, valid_time},
    project_file::{self, SavedState},
    tracer::{Cache as TraceCache, Settings as TraceSettings, Tracer},
};

#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct LocalTransform {
    pub translation: [f32; 3],
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
}

impl LocalTransform {
    pub fn matrix(self) -> Mat4 {
        Mat4::from_scale_rotation_translation(
            self.scale.into(),
            Quat::from_array(self.rotation).normalize(),
            self.translation.into(),
        )
    }
}

pub struct Node {
    pub name: String,
    pub parent: Option<usize>,
    pub joint: bool,
    pub rest: LocalTransform,
    pub matrix: Mat4,
}

pub struct Skin {
    pub name: String,
    pub joints: Vec<usize>,
    pub inverse_bind: Vec<Mat4>,
}

pub struct Surface {
    pub node: usize,
    pub skin: Option<usize>,
    pub positions: Vec<Vec3>,
    pub triangles: Vec<[usize; 3]>,
    pub weights: Vec<Vec<(usize, f32)>>,
    pub color: [f32; 3],
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Property {
    Translation,
    Rotation,
    Scale,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Interpolation {
    Step,
    Linear,
    Cubic,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Track {
    pub node: usize,
    pub property: Property,
    pub interpolation: Interpolation,
    pub times: Vec<f32>,
    pub values: Vec<Vec4>,
}

impl Track {
    pub fn stride(&self) -> usize {
        if matches!(self.interpolation, Interpolation::Cubic) {
            3
        } else {
            1
        }
    }
    pub fn apply(&self, time: f32, local: &mut LocalTransform) {
        let value = self.sample(time);
        match self.property {
            Property::Translation => local.translation = value.truncate().to_array(),
            Property::Rotation => {
                local.rotation = Quat::from_array(value.to_array()).normalize().to_array()
            }
            Property::Scale => local.scale = value.truncate().to_array(),
        }
    }

    fn sample(&self, time: f32) -> Vec4 {
        let stride = if matches!(self.interpolation, Interpolation::Cubic) {
            3
        } else {
            1
        };
        let value = |key: usize| self.values[key * stride + stride / 2];
        let right = self.times.partition_point(|key| *key <= time);
        if right == 0 {
            return value(0);
        }
        if right == self.times.len() || matches!(self.interpolation, Interpolation::Step) {
            return value(right - 1);
        }
        let left = right - 1;
        let dt = self.times[right] - self.times[left];
        let t = (time - self.times[left]) / dt;
        let p0 = value(left);
        let p1 = value(right);
        match self.interpolation {
            Interpolation::Step => p0,
            Interpolation::Linear if matches!(self.property, Property::Rotation) => {
                let q0 = Quat::from_array(p0.to_array()).normalize();
                let q1 = Quat::from_array(p1.to_array()).normalize();
                Vec4::from_array(q0.slerp(q1, t).to_array())
            }
            Interpolation::Linear => p0.lerp(p1, t),
            Interpolation::Cubic => {
                let m0 = self.values[left * 3 + 2] * dt;
                let m1 = self.values[right * 3] * dt;
                let t2 = t * t;
                let t3 = t2 * t;
                let result = p0 * (2.0 * t3 - 3.0 * t2 + 1.0)
                    + m0 * (t3 - 2.0 * t2 + t)
                    + p1 * (-2.0 * t3 + 3.0 * t2)
                    + m1 * (t3 - t2);
                if matches!(self.property, Property::Rotation) && result.length_squared() < 1e-12 {
                    p0
                } else {
                    result
                }
            }
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Clip {
    pub name: String,
    pub duration: f32,
    pub tracks: Vec<Track>,
}

pub struct Rig {
    pub colliders: Vec<crate::collision::Shape>,
    pub bone_tips: Vec<Vec<(usize, Vec3)>>,
    pub name: String,
    pub source_glb: Vec<u8>,
    pub nodes: Vec<Node>,
    pub order: Vec<usize>,
    pub skins: Vec<Skin>,
    pub surfaces: Vec<Surface>,
    pub clips: Vec<Clip>,
    pub warnings: Vec<String>,
}

pub struct Pose {
    pub local: Vec<LocalTransform>,
    pub authored: Vec<LocalTransform>,
    pub ik: Vec<IkResult>,
    pub appendages: Vec<AppendageStatus>,
    pub world: Vec<Mat4>,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PoseEdit {
    pub node_id: usize,
    pub translation: Option<[f32; 3]>,
    pub rotation: Option<[f32; 4]>,
    pub scale: Option<[f32; 3]>,
}

impl PoseEdit {
    fn apply(self, local: &mut LocalTransform) {
        if let Some(v) = self.translation {
            local.translation = v;
        }
        if let Some(v) = self.rotation {
            local.rotation = Quat::from_array(v).normalize().to_array();
        }
        if let Some(v) = self.scale {
            local.scale = v;
        }
    }

    pub fn validate(self, rig: &Rig) -> Result<()> {
        ensure!(
            rig.nodes.get(self.node_id).is_some_and(|node| node.joint),
            "Unknown joint {}",
            self.node_id
        );
        ensure!(
            self.translation.is_some() || self.rotation.is_some() || self.scale.is_some(),
            "Joint {} has no transform channels",
            self.node_id
        );
        ensure!(
            self.translation
                .into_iter()
                .flatten()
                .chain(self.scale.into_iter().flatten())
                .all(f32::is_finite),
            "Translation and scale must be finite"
        );
        if let Some(v) = self.rotation {
            let length = Quat::from_array(v).length_squared();
            ensure!(
                length.is_finite() && length > 1e-12,
                "Rotation must be a finite nonzero XYZW quaternion"
            );
        }
        Ok(())
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
pub struct EditState {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub reels: BTreeMap<usize, crate::cinema::Reel>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub library: BTreeMap<String, crate::capture::Frame>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sequences: BTreeMap<usize, crate::production::montage::Sequence>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub attacks: BTreeMap<usize, crate::combat::Attack>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub graphs: BTreeMap<usize, crate::graph::Stack>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub bodies: BTreeMap<usize, crate::body::Body>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub masses: BTreeMap<usize, f32>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub hitboxes: BTreeMap<usize, crate::collision::Hitbox>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub collisions: BTreeMap<usize, crate::collision::Setting>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub rules: BTreeMap<usize, crate::joint::Rule>,
    pub clips: Vec<Arc<Clip>>,
    pub chains: Vec<Chain>,
    #[serde(default)]
    pub appendages: Vec<Controller>,
    #[serde(default)]
    pub tracers: Vec<Tracer>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub transitions: Vec<crate::motion::Span>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub props: Vec<crate::props::Prop>,
}

impl EditState {
    pub fn validate(&self, rig: &Rig) -> Result<()> {
        self.validate_spans()?;
        for (&id, reel) in &self.reels {
            reel.validate(
                self.clips
                    .get(id)
                    .context("Unknown cinematic clip")?
                    .duration,
            )?;
        }
        ensure!(self.library.len() <= 256, "Limit of 256 poses");
        for (name, pose) in &self.library {
            ensure!(
                !name.trim().is_empty() && name.chars().count() <= 96,
                "Invalid pose name"
            );
            pose.validate_library(rig)?;
        }
        for (&id, v) in &self.sequences {
            v.validate(
                rig,
                self.clips
                    .get(id)
                    .context("Unknown sequence clip")?
                    .duration,
            )?;
        }
        for (&id, a) in &self.attacks {
            a.validate(rig, self, id)?;
        }
        for (&id, stack) in &self.graphs {
            stack.validate(rig, self, id)?;
        }
        for (&i, &m) in &self.masses {
            ensure!(
                rig.nodes.get(i).is_some_and(|n| n.joint) && (0.0..=100000.).contains(&m),
                "Invalid joint mass"
            );
        }
        if !self.masses.is_empty() {
            ensure!(
                rig.nodes
                    .iter()
                    .enumerate()
                    .any(|(i, n)| n.joint && crate::body::mass(rig, self, i) > 0.),
                "Set a positive mass on at least one joint"
            );
        }
        for (&node, hitbox) in &self.hitboxes {
            ensure!(node == hitbox.part, "Invalid hitbox joint");
            hitbox.validate(rig)?;
        }
        for (&node, s) in &self.collisions {
            ensure!(s.part == node, "Invalid collision part");
            s.validate(rig)?;
        }
        for (&node, rule) in &self.rules {
            rule.validate(rig, node)?;
        }
        for prop in &self.props {
            prop.validate(rig)?;
        }
        for clip in &self.clips {
            clip.validate(rig)?;
        }
        let mut ids = std::collections::HashSet::new();
        let mut used = std::collections::HashSet::new();
        for chain in &self.chains {
            ensure!(
                ids.insert(chain.id) && chain.id < u64::MAX,
                "Duplicate or invalid IK ID"
            );
            ensure!(
                chain.joints().into_iter().all(|joint| used.insert(joint)),
                "IK chains cannot share joints"
            );
            chain.validate(rig, &self.clips)?;
        }
        for (&id, b) in &self.bodies {
            b.validate(rig, self, id)?;
        }
        ids.clear();
        for controller in &self.appendages {
            ensure!(
                ids.insert(controller.id) && controller.id < u64::MAX,
                "Duplicate or invalid creature controller ID"
            );
            controller.validate(rig, &self.clips)?;
            ensure!(
                controller.joints().iter().all(|&joint| used.insert(joint)),
                "Controllers cannot share joints"
            );
        }
        ids.clear();
        for tracer in &self.tracers {
            ensure!(
                ids.insert(tracer.id) && tracer.id < u64::MAX,
                "Duplicate or invalid tracer ID"
            );
            tracer.settings.validate(rig, &self.clips)?;
        }
        Ok(())
    }
}

#[derive(Default, Clone, Copy)]
pub struct Preview {
    pub local: Option<PoseEdit>,
    pub goal: Option<(u64, Goal)>,
    pub appendage: Option<(u64, Values)>,
}

#[derive(Default)]
pub struct Project {
    pub collision_focus: Option<crate::collision::Interval>,
    pub(crate) collision_origin: Option<(Option<usize>, f32, Vec<crate::collision::Hull>)>,
    pub rig: Option<Arc<Rig>>,
    pub revision: u64,
    pub source: u64,
    pub playing: bool,
    pub clip_id: Option<usize>,
    pub time: f32,
    pub content: EditState,
    pub path: Option<PathBuf>,
    pub dirty: bool,
    // Publish a pending window edit before releasing the renderer's read lock.
    pub window_preview: Option<std::sync::atomic::AtomicBool>,
    next_chain: u64,
    next_appendage: u64,
    next_tracer: u64,
    pub(crate) trace_cache: Mutex<TraceCache>,
    // Content identity survives undo/redo. The public revision must always advance for MCP.
    content_id: u64,
    saved_id: u64,
    undo: Vec<(u64, EditState)>,
    redo: Vec<(u64, EditState)>,
    pub(crate) overrides: BTreeMap<usize, PoseEdit>,
}

pub type SharedProject = RwLock<Project>;

impl Project {
    pub fn has_window_preview(&self) -> bool {
        self.window_preview
            .as_ref()
            .is_some_and(|active| active.load(std::sync::atomic::Ordering::Relaxed))
    }

    pub fn mark_window_preview(&self, active: bool) {
        if let Some(flag) = &self.window_preview {
            flag.store(active, std::sync::atomic::Ordering::Relaxed);
        }
    }

    pub fn replace(&mut self, rig: Rig) {
        self.load(rig, None, Path::new(""));
    }

    pub fn load(&mut self, mut rig: Rig, saved: Option<SavedState>, path: &Path) {
        let imported = EditState {
            clips: std::mem::take(&mut rig.clips)
                .into_iter()
                .map(Arc::new)
                .collect(),
            chains: Vec::new(),
            appendages: Vec::new(),
            tracers: Vec::new(),
            ..Default::default()
        };
        if let Some(saved) = saved {
            self.content = saved.content;
            self.clip_id = saved.clip_id;
            self.time = saved.time_seconds;
            self.path = Some(path.to_path_buf());
        } else {
            self.content = imported;
            self.clip_id = (!self.content.clips.is_empty()).then_some(0);
            self.time = 0.0;
            self.path = None;
        }
        self.next_chain = self
            .content
            .chains
            .iter()
            .map(|chain| chain.id)
            .max()
            .map_or(0, |id| id + 1);
        self.next_appendage = self
            .content
            .appendages
            .iter()
            .map(|item| item.id)
            .max()
            .map_or(0, |id| id + 1);
        self.next_tracer = self
            .content
            .tracers
            .iter()
            .map(|tracer| tracer.id)
            .max()
            .map_or(0, |id| id + 1);
        self.overrides.clear();
        self.mark_window_preview(false);
        self.undo.clear();
        self.redo.clear();
        self.rig = Some(Arc::new(rig));
        self.collision_origin = None;
        self.collision_focus = None;
        self.source += 1;
        self.playing = false;
        self.dirty = false;
        self.revision += 1;
        self.content_id = self.revision;
        self.saved_id = self.content_id;
    }

    pub fn save(&mut self, path: &Path) -> Result<()> {
        self.path = Some(project_file::save(self, path)?);
        self.saved_id = self.content_id;
        self.dirty = false;
        Ok(())
    }

    pub fn export_snapshot(&self) -> Result<ExportSnapshot> {
        let rig = self.rig.as_ref().context("Import a GLB rig first")?;
        Ok(ExportSnapshot {
            rig: Arc::clone(rig),
            content: self.content.clone(),
            revision: self.revision,
            has_preview: self.has_pose_overrides(),
        })
    }

    pub fn rig(&self) -> Result<&Rig> {
        self.rig.as_deref().context("Import a GLB rig first")
    }

    pub fn clip(&self, id: usize) -> Result<&Clip> {
        self.content
            .clips
            .get(id)
            .map(Arc::as_ref)
            .with_context(|| format!("Unknown clip {id}"))
    }

    pub fn duration(&self) -> f32 {
        self.clip_id
            .map_or(0.0, |clip| self.content.clips[clip].duration)
    }

    fn checked_time(&self, clip: Option<usize>, time: f32) -> Result<f32> {
        self.rig()?;
        let max = match clip {
            Some(id) => self.clip(id)?.duration,
            None => 0.0,
        };
        ensure!(
            time.is_finite() && time >= 0.0 && time <= max,
            "Time must be between 0 and {max} seconds"
        );
        Ok(time)
    }

    pub fn set_view(&mut self, clip: Option<usize>, time: f32) -> Result<()> {
        self.time = self.checked_time(clip, time)?;
        self.collision_origin = None;
        self.collision_focus = None;
        self.clip_id = clip;
        self.playing = false;
        Ok(())
    }

    pub fn create_clip(&mut self, revision: u64, name: String, duration: f32) -> Result<usize> {
        self.check_revision(revision)?;
        self.rig()?;
        valid_time(duration)?;
        ensure!(!name.trim().is_empty(), "Enter a clip name");
        let mut next = self.content.clone();
        let id = next.clips.len();
        next.clips.push(Arc::new(Clip {
            name,
            duration,
            tracks: Vec::new(),
        }));
        self.commit(next);
        self.set_view(Some(id), 0.0)?;
        Ok(id)
    }

    pub fn edit_keys(
        &mut self,
        revision: u64,
        id: usize,
        mut operations: Vec<KeyOperation>,
    ) -> Result<()> {
        self.check_revision(revision)?;
        let rig = self.rig()?;
        self.clip(id)?;
        let mut next = self.content.clone();
        let clip = Arc::make_mut(&mut next.clips[id]);
        self.guard_keys(id, &mut operations)?;
        clip.edit(rig, operations)?;
        clip.validate(rig)?;
        Self::evaluate(
            rig,
            &next,
            self.clip_id,
            self.time,
            &self.overrides,
            Preview::default(),
        )?;
        let start = self.motion_start();
        self.commit(next);
        self.collision_origin = start;
        Ok(())
    }

    pub fn create_ik(&mut self, revision: u64, setup: ChainSetup) -> Result<u64> {
        self.check_revision(revision)?;
        let rig = self.rig()?;
        let pose = self.pose(self.clip_id, self.time)?;
        let id = self.next_chain;
        let chain = Chain::create(id, rig, &pose, setup)?;
        let mut next = self.content.clone();
        next.chains.push(chain);
        next.validate(rig)?;
        self.next_chain = id.checked_add(1).context("Too many IK chains")?;
        self.commit(next);
        Ok(id)
    }

    pub fn edit_ik(&mut self, revision: u64, id: u64, change: IkEdit) -> Result<()> {
        self.check_revision(revision)?;
        let rig = self.rig()?;
        let mut next = self.content.clone();
        let index = next
            .chains
            .iter()
            .position(|chain| chain.id == id)
            .with_context(|| format!("Unknown IK chain {id}"))?;
        let chain = &mut next.chains[index];
        match change {
            IkEdit::Configure {
                axis,
                min_bend_degrees,
                max_bend_degrees,
                enabled,
            } => {
                next.rules.remove(&chain.mid_id);
                chain.calibration = None;
                chain.axis = axis.normalize_or_zero();
                chain.min_bend_degrees = min_bend_degrees;
                chain.max_bend_degrees = max_bend_degrees;
                chain.enabled = enabled;
            }
            IkEdit::SetGoal { at, goal } => {
                let goal = if self.content.collisions_on() {
                    let clip = at.map(|v| v.0);
                    let time = if let Some((id, t)) = at {
                        t.min(self.clip(id)?.duration)
                    } else {
                        0.
                    };
                    self.safe_preview(
                        clip,
                        time,
                        Preview {
                            goal: Some((id, goal)),
                            ..Default::default()
                        },
                    )?
                    .0
                    .goal
                    .unwrap()
                    .1
                } else {
                    goal
                };
                if let Some((clip_id, time)) = at {
                    self.clip(clip_id)?;
                    valid_time(time)?;
                    let clip = Arc::make_mut(&mut next.clips[clip_id]);
                    clip.duration = clip.duration.max(time);
                }
                chain.set_goal(at, goal)?;
            }
            IkEdit::DeleteKey { clip_id, time } => {
                valid_time(time)?;
                chain.delete_goal_key(clip_id, time)?;
            }
            IkEdit::RootLimits(limits) => chain.root_limits = limits,
            IkEdit::Remove => {
                next.chains.remove(index);
            }
        }
        next.validate(rig)?;
        let start = self.motion_start();
        self.commit(next);
        self.collision_origin = start;
        Ok(())
    }

    pub fn create_appendage(&mut self, revision: u64, name: String, preset: Preset) -> Result<u64> {
        self.check_revision(revision)?;
        let rig = self.rig()?;
        let pose = self.pose(self.clip_id, self.time)?;
        let id = self.next_appendage;
        let controller = Controller::new(id, name, preset, rig, &pose)?;
        let mut next = self.content.clone();
        next.appendages.push(controller);
        next.validate(rig)?;
        self.next_appendage = id.checked_add(1).context("Too many creature controllers")?;
        self.commit(next);
        Ok(id)
    }

    pub fn edit_appendage(&mut self, revision: u64, id: u64, edit: AppendageEdit) -> Result<()> {
        self.edit_appendages(revision, vec![(id, edit)])
    }

    pub fn edit_appendages(
        &mut self,
        revision: u64,
        edits: Vec<(u64, AppendageEdit)>,
    ) -> Result<()> {
        self.check_revision(revision)?;
        ensure!(!edits.is_empty(), "Provide at least one controller edit");
        let rig = self.rig()?;
        let mut next = self.content.clone();
        for (operation, (id, mut edit)) in edits.into_iter().enumerate() {
            let index = next
                .appendages
                .iter()
                .position(|item| item.id == id)
                .with_context(|| {
                    format!("Controller operation {operation}: unknown controller {id}")
                })?;
            if next.collisions_on() {
                let change = match &mut edit {
                    AppendageEdit::Set { values } => Some((None, 0., values)),
                    AppendageEdit::UpsertKey {
                        clip_id,
                        time_seconds,
                        values,
                    } => {
                        let end = next.clips.get(*clip_id).context("Unknown clip")?.duration;
                        Some((Some(*clip_id), time_seconds.min(end), values))
                    }
                    _ => None,
                };
                if let Some((clip, time, values)) = change {
                    *values = self.guard_controller(&next, clip, time, id, *values)?.0;
                }
            }
            if matches!(edit, AppendageEdit::Remove) {
                next.appendages.remove(index);
            } else {
                next.appendages[index]
                    .edit(rig, &mut next.clips, edit)
                    .with_context(|| {
                        format!("Controller operation {operation} on controller {id}")
                    })?;
            }
        }
        next.validate(rig)?;
        self.commit(next);
        Ok(())
    }

    pub fn create_tracer(&mut self, revision: u64, settings: TraceSettings) -> Result<u64> {
        self.check_revision(revision)?;
        settings.validate(self.rig()?, &self.content.clips)?;
        let mut next = self.content.clone();
        let id = self.next_tracer;
        self.next_tracer = id.checked_add(1).context("Too many tracers")?;
        next.tracers.push(Tracer { id, settings });
        self.commit(next);
        Ok(id)
    }

    pub fn edit_tracer(
        &mut self,
        revision: u64,
        id: u64,
        settings: Option<TraceSettings>,
    ) -> Result<()> {
        self.check_revision(revision)?;
        let mut next = self.content.clone();
        let index = next
            .tracers
            .iter()
            .position(|tracer| tracer.id == id)
            .with_context(|| format!("Unknown tracer {id}"))?;
        if let Some(settings) = settings {
            settings.validate(self.rig()?, &next.clips)?;
            next.tracers[index].settings = settings;
        } else {
            next.tracers.remove(index);
        }
        self.commit(next);
        Ok(())
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn history(&mut self, revision: u64, redo: bool) -> Result<()> {
        self.check_revision(revision)?;
        let (source, destination) = if redo {
            (&mut self.redo, &mut self.undo)
        } else {
            (&mut self.undo, &mut self.redo)
        };
        let (id, next) = source.pop().context(if redo {
            "Nothing to redo"
        } else {
            "Nothing to undo"
        })?;
        destination.push((self.content_id, std::mem::replace(&mut self.content, next)));
        self.on_edit(id);
        Ok(())
    }

    pub fn scratch(&self) -> Self {
        Self {
            rig: self.rig.clone(),
            content: self.content.clone(),
            clip_id: self.clip_id,
            time: self.time,
            revision: self.revision + 1,
            source: self.source,
            ..Default::default()
        }
    }

    pub fn sample_time(&self) -> f32 {
        self.content.sample_time(self.clip_id, self.time)
    }

    pub(crate) fn commit(&mut self, content: EditState) {
        self.undo.push((
            self.content_id,
            std::mem::replace(&mut self.content, content),
        ));
        if self.undo.len() > 32 {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.on_edit(self.revision + 1);
    }

    fn on_edit(&mut self, content_id: u64) {
        self.collision_origin = None;
        self.collision_focus = None;
        self.revision += 1;
        self.mark_window_preview(false);
        self.content_id = content_id;
        self.dirty = self.content_id != self.saved_id;
        self.playing = false;
        if self
            .clip_id
            .is_some_and(|id| id >= self.content.clips.len())
        {
            self.clip_id = (!self.content.clips.is_empty()).then_some(0);
        }
        self.time = self.time.min(self.duration());
    }

    pub fn set_pose(&mut self, revision: u64, mut edits: Vec<PoseEdit>) -> Result<()> {
        self.check_revision(revision)?;
        let rig = self.rig()?;
        ensure!(!edits.is_empty(), "Provide at least one pose edit");
        for edit in &edits {
            edit.validate(rig)?;
        }
        self.guarded_edits(self.clip_id, self.time, &mut edits)?;
        let mut next = self.overrides.clone();
        for edit in edits {
            let entry = next.entry(edit.node_id).or_insert(edit);
            entry.translation = edit.translation.or(entry.translation);
            entry.rotation = edit.rotation.or(entry.rotation);
            entry.scale = edit.scale.or(entry.scale);
        }
        Self::evaluate(
            rig,
            &self.content,
            self.clip_id,
            self.time,
            &next,
            Preview::default(),
        )?;
        self.overrides = next;
        self.collision_origin = None;
        self.collision_focus = None;
        self.revision += 1;
        Ok(())
    }

    pub fn has_pose_overrides(&self) -> bool {
        !self.overrides.is_empty()
    }

    pub fn clear_pose(&mut self, revision: u64) -> Result<()> {
        self.check_revision(revision)?;
        if !self.overrides.is_empty() {
            self.overrides.clear();
            self.collision_origin = None;
            self.collision_focus = None;
            self.revision += 1;
        }
        Ok(())
    }

    pub fn check_revision(&self, expected: u64) -> Result<()> {
        ensure!(
            self.revision == expected,
            "Revision conflict: current revision is {}",
            self.revision
        );
        Ok(())
    }

    pub fn pose(&self, clip: Option<usize>, time: f32) -> Result<Pose> {
        self.preview_pose(clip, time, Preview::default())
    }

    pub fn preview_pose(&self, clip: Option<usize>, time: f32, preview: Preview) -> Result<Pose> {
        self.checked_time(clip, time)?;
        let preview = self.safe_preview(clip, time, preview)?.0;
        Self::evaluate(
            self.rig()?,
            &self.content,
            clip,
            self.checked_time(clip, time)?,
            &self.overrides,
            preview,
        )
    }

    pub(crate) fn evaluate(
        rig: &Rig,
        content: &EditState,
        clip: Option<usize>,
        time: f32,
        overrides: &BTreeMap<usize, PoseEdit>,
        preview: Preview,
    ) -> Result<Pose> {
        let clock = time;
        let body = clip
            .and_then(|id| content.bodies.get(&id))
            .filter(|b| b.enabled);
        let time = content.sample_time(clip, time);
        let mut local: Vec<_> = rig.nodes.iter().map(|node| node.rest).collect();
        let mut updated = vec![false; local.len()];
        if let Some(clip) = clip {
            for track in &content.clips[clip].tracks {
                track.apply(time, &mut local[track.node]);
                updated[track.node] = true;
            }
        }
        for edit in overrides.values().copied().chain(preview.local) {
            edit.validate(rig)?;
            edit.apply(&mut local[edit.node_id]);
            updated[edit.node_id] = true;
        }
        for (&node, &rule) in &content.rules {
            if rule.enabled {
                let rest = Quat::from_array(rig.nodes[node].rest.rotation).normalize();
                local[node].rotation = rule
                    .constrain(rest, Quat::from_array(local[node].rotation).normalize())
                    .to_array();
                updated[node] = true;
            }
        }
        // Capture and direct editing must see the base input, otherwise each
        // retake would add the current layer deltas a second time.
        let graph = clip
            .and_then(|id| content.graphs.get(&id))
            .filter(|g| g.active().next().is_some());
        let base = graph.map(|g| {
            let before = local.clone();
            g.local(clock, &mut local, &mut updated);
            for (&id, rule) in content.rules.iter().filter(|(_, r)| r.enabled) {
                let rest = Quat::from_array(rig.nodes[id].rest.rotation).normalize();
                local[id].rotation = rule
                    .constrain(rest, Quat::from_array(local[id].rotation).normalize())
                    .to_array();
            }
            before
        });
        let mut authored = local.clone();
        let mut world = vec![Mat4::IDENTITY; local.len()];
        let mut pass = 0;
        loop {
            rebuild_world(rig, &local, &updated, &mut world)?;
            let mut results = Vec::with_capacity(content.chains.len());
            let mut appendages = Vec::with_capacity(content.appendages.len());
            enum Operation<'a> {
                Limb(&'a Chain),
                Creature(&'a Controller),
            }
            let order: Vec<_> = {
                let mut rank = vec![0; rig.nodes.len()];
                for (position, &joint) in rig.order.iter().enumerate() {
                    rank[joint] = position;
                }
                let mut ordered =
                    Vec::with_capacity(content.chains.len() + content.appendages.len());
                ordered.extend(
                    content
                        .chains
                        .iter()
                        .filter(|chain| chain.enabled)
                        .map(|chain| (rank[chain.root_id], Operation::Limb(chain))),
                );
                ordered.extend(
                    content
                        .appendages
                        .iter()
                        .filter(|controller| controller.enabled)
                        .map(|controller| {
                            let root = controller
                                .rotating_joints()
                                .iter()
                                .map(|&joint| rank[joint])
                                .min()
                                .unwrap();
                            (root, Operation::Creature(controller))
                        }),
                );
                ordered.sort_by_key(|(rank, _)| *rank);
                ordered
            };
            for (_, operation) in order {
                let chain = match operation {
                    Operation::Limb(chain) => chain,
                    Operation::Creature(controller) => {
                        let values = preview
                            .appendage
                            .filter(|(id, _)| *id == controller.id)
                            .map_or_else(|| controller.sample(clip, time), |(_, values)| values);
                        let solved = controller.solve(rig, &mut local, &world, values);
                        if solved.is_ok() {
                            for &joint in controller.rotating_joints() {
                                updated[joint] = true;
                            }
                            rebuild_world(rig, &local, &updated, &mut world)?;
                        }
                        let (achieved, residual) = match (controller.preset, values) {
                            (Preset::Tentacle { tip_id, .. }, Values::Tentacle { target, .. }) => {
                                let position = world[tip_id].w_axis.truncate();
                                let distance = position.distance(target);
                                (Some(position), distance.is_finite().then_some(distance))
                            }
                            _ => (None, None),
                        };
                        let (status, detail) = match solved {
                            Err(error) => ("unsupported_pose", Some(error.to_string())),
                            Ok(())
                                if achieved.is_some()
                                    && residual.is_none_or(|error| error > 0.001) =>
                            {
                                (
                                    "limited",
                                    Some(
                                        "Target remains outside the solved pose by more than 1 mm"
                                            .into(),
                                    ),
                                )
                            }
                            Ok(()) if achieved.is_some() => ("reached", None),
                            Ok(()) => ("applied", None),
                        };
                        appendages.push(AppendageStatus {
                            controller_id: controller.id,
                            values,
                            status,
                            achieved_position: achieved,
                            residual_meters: residual,
                            detail,
                        });
                        continue;
                    }
                };
                let mut goal = preview
                    .goal
                    .filter(|(id, _)| *id == chain.id)
                    .map_or_else(|| chain.sample(clip, time), |(_, goal)| goal);
                if let Some(g) = graph {
                    g.goal(clock, chain.tip_id, &mut goal);
                }
                if let Some(contact) = body.and_then(|b| b.contact(chain.tip_id, clock)) {
                    goal.target = goal.target.lerp(contact.target_m, contact.weight(clock));
                }
                let solved = chain.solve(
                    rig,
                    &mut local,
                    &world,
                    goal,
                    content.rules.get(&chain.root_id).copied(),
                );
                let (status, bend_degrees, detail) = match solved {
                    Ok((bend, reason)) => {
                        updated[chain.root_id] = true;
                        updated[chain.mid_id] = true;
                        rebuild_world(rig, &local, &updated, &mut world)?;
                        if let Some(b) = body
                            && b.orient(rig, content, &mut local, &world, chain.tip_id, clock)
                        {
                            updated[chain.tip_id] = true;
                            rebuild_world(rig, &local, &updated, &mut world)?;
                        }
                        (
                            if reason.is_some() {
                                "limited"
                            } else {
                                "reached"
                            },
                            Some(bend),
                            reason.map(str::to_owned),
                        )
                    }
                    Err(error) => ("unsupported_pose", None, Some(error.to_string())),
                };
                let achieved = world[chain.tip_id].w_axis.truncate();
                results.push(IkResult {
                    chain_id: chain.id,
                    status,
                    requested_position: goal.target,
                    achieved_position: achieved,
                    residual_meters: achieved.distance(goal.target),
                    bend_degrees,
                    detail,
                });
            }
            let mut pose = Pose {
                local,
                authored,
                world,
                ik: results,
                appendages,
            };
            if !matches!(body, Some(b) if pass<14 && b.adjust(rig,content,clock,&mut pose)?) {
                if let Some(base) = base {
                    pose.authored = base;
                }
                return Ok(pose);
            }
            let b = body.unwrap();
            pass += 1;
            updated[b.pelvis] = true;
            if let Some(s) = b.spine {
                updated[s] = true;
            }
            let hips = pose.local[b.pelvis];
            let spine = b.spine.map(|s| (s, pose.local[s]));
            local = pose.local;
            world = pose.world;
            authored = pose.authored;
            local.copy_from_slice(&authored);
            local[b.pelvis] = hips;
            if let Some((s, v)) = spine {
                local[s] = v;
            }
        }
    }
}

#[derive(Clone)]
pub struct ExportSnapshot {
    pub rig: Arc<Rig>,
    pub content: EditState,
    pub revision: u64,
    pub has_preview: bool,
}

impl ExportSnapshot {
    pub fn clip(&self, id: usize) -> Result<&Clip> {
        self.content
            .clips
            .get(id)
            .map(Arc::as_ref)
            .with_context(|| format!("Unknown clip {id}"))
    }

    pub fn pose(&self, clip: usize, time: f32) -> Result<Pose> {
        Project::evaluate(
            &self.rig,
            &self.content,
            Some(clip),
            time,
            &BTreeMap::new(),
            Preview::default(),
        )
    }
}

pub enum IkEdit {
    RootLimits(Option<[[f32; 2]; 3]>),
    Configure {
        axis: Vec3,
        min_bend_degrees: f32,
        max_bend_degrees: f32,
        enabled: bool,
    },
    SetGoal {
        at: Option<(usize, f32)>,
        goal: Goal,
    },
    DeleteKey {
        clip_id: usize,
        time: f32,
    },
    Remove,
}

fn rebuild_world(
    rig: &Rig,
    local: &[LocalTransform],
    updated: &[bool],
    world: &mut [Mat4],
) -> Result<()> {
    for &id in &rig.order {
        let node = &rig.nodes[id];
        let matrix = if updated[id] {
            local[id].matrix()
        } else {
            node.matrix
        };
        world[id] = node.parent.map_or(matrix, |parent| world[parent] * matrix);
        ensure!(world[id].is_finite(), "Transform overflow at node {id}");
    }
    Ok(())
}

impl Rig {
    pub fn import(path: &Path) -> Result<Self> {
        crate::import::load(path)
    }

    pub fn display_positions(&self, surface: &Surface, pose: &Pose) -> Vec<Vec3> {
        let node_transform = pose.world[surface.node];
        let Some(skin) = surface.skin.map(|id| &self.skins[id]) else {
            return surface
                .positions
                .iter()
                .map(|&p| node_transform.transform_point3(p))
                .collect();
        };
        let palette: Vec<_> = skin
            .joints
            .iter()
            .zip(&skin.inverse_bind)
            .map(|(&joint, bind)| pose.world[joint] * bind)
            .collect();
        surface
            .positions
            .iter()
            .zip(&surface.weights)
            .map(|(&p, weights)| {
                if weights.is_empty() {
                    return node_transform.transform_point3(p);
                }
                weights
                    .iter()
                    .fold(Vec3::ZERO, |position, &(joint, weight)| {
                        position + weight * palette[joint].transform_point3(p)
                    })
            })
            .collect()
    }
}
