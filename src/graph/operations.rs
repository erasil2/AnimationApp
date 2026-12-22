use super::*;

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LayerEdit {
    pub layer_id: Option<u64>,
    pub name: Option<String>,
    pub weight: Option<f32>,
    pub blend: Option<Blend>,
    pub mask: Option<Vec<usize>>,
    pub muted: Option<bool>,
    pub solo: Option<bool>,
    pub locked: Option<bool>,
    pub index: Option<usize>,
    pub duplicate: bool,
    pub remove: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArcEdit {
    pub layer_id: u64,
    pub node_id: usize,
    pub from_seconds: f32,
    pub to_seconds: f32,
    pub bend_m: Vec3,
    #[serde(default)]
    pub handles_x: Option<[f32; 2]>,
    #[serde(default)]
    pub replace: bool,
}
impl Stack {
    fn layer_index(&self, id: u64) -> Result<usize> {
        self.layers
            .iter()
            .position(|l| l.layer_id == id)
            .context("Unknown layer ID")
    }
    fn allocate(&mut self) -> Result<u64> {
        let n = self.next_id;
        self.next_id = n.checked_add(1).context("Layer ID overflow")?;
        Ok(n)
    }
    fn edit(&mut self, e: LayerEdit) -> Result<u64> {
        let mut l = if let Some(id) = e.layer_id {
            let idx = self.layer_index(id)?;
            if e.duplicate {
                ensure!(!e.remove, "Choose duplicate or remove");
                let mut l = self.layers[idx].clone();
                l.layer_id = self.allocate()?;
                l.name = format!("{} copy", l.name.chars().take(90).collect::<String>());
                l.locked = false;
                l.solo = false;
                l.muted = true;
                l
            } else {
                let old = &self.layers[idx];
                if old.locked {
                    ensure!(
                        e.locked == Some(false)
                            && !e.remove
                            && e.index.is_none()
                            && e.weight.is_none()
                            && e.blend.is_none()
                            && e.name.is_none()
                            && e.mask.is_none(),
                        "Unlock the layer first"
                    );
                }
                if e.remove {
                    self.layers.remove(idx);
                    return Ok(id);
                }
                old.clone()
            }
        } else {
            ensure!(!e.duplicate && !e.remove, "Specify a layer ID");
            let id = self.allocate()?;
            Layer {
                layer_id: id,
                name: format!("Layer {}", id + 1),
                blend: Blend::Additive,
                weight: 1.,
                muted: false,
                solo: false,
                locked: false,
                mask: vec![],
                curves: vec![],
            }
        };
        let id = l.layer_id;
        if let Some(v) = e.name {
            l.name = v;
        }
        if let Some(v) = e.weight {
            l.weight = v;
        }
        if let Some(v) = e.blend {
            l.blend = v;
        }
        if let Some(v) = e.mask {
            l.mask = v;
        }
        if let Some(v) = e.muted {
            l.muted = v;
        }
        if let Some(v) = e.solo {
            l.solo = v;
        }
        if let Some(v) = e.locked {
            l.locked = v;
        }
        let mut index = self.layers.len();
        if let Ok(i) = self.layer_index(id) {
            self.layers.remove(i);
            index = i;
        }
        let index = e.index.unwrap_or(index);
        ensure!(index <= self.layers.len(), "Invalid layer order");
        self.layers.insert(index, l);
        Ok(id)
    }
}
impl Project {
    fn graph_edit<T>(
        &mut self,
        revision: u64,
        edit: impl FnOnce(&mut Stack) -> Result<T>,
    ) -> Result<T> {
        self.check_revision(revision)?;
        ensure!(
            !self.has_window_preview() && !self.has_pose_overrides(),
            "Commit the pending pose before editing curves"
        );
        let clip = self.clip_id.context("Select a clip")?;
        let mut next = self.content.clone();
        let answer = edit(next.graphs.entry(clip).or_default())?;
        let rig = self.rig()?;
        next.validate(rig)?;
        Self::evaluate(
            rig,
            &next,
            Some(clip),
            self.time,
            &self.overrides,
            Default::default(),
        )?;
        self.commit(next);
        Ok(answer)
    }
    pub(crate) fn insert_motion_layer(
        &mut self,
        revision: u64,
        name: String,
        mask: Vec<usize>,
        curves: Vec<Curve>,
    ) -> Result<u64> {
        self.graph_edit(revision, |stack| {
            let id = stack.edit(LayerEdit {
                name: Some(name),
                mask: Some(mask),
                ..Default::default()
            })?;
            let idx = stack.layer_index(id)?;
            stack.layers[idx].curves = curves;
            Ok(id)
        })
    }
    pub fn edit_layer(&mut self, revision: u64, e: LayerEdit) -> Result<u64> {
        self.graph_edit(revision, |stack| stack.edit(e))
    }
    pub fn set_curves(&mut self, revision: u64, id: u64, curves: Vec<Curve>) -> Result<()> {
        self.graph_edit(revision, |stack| {
            let idx = stack.layer_index(id)?;
            let layer = &mut stack.layers[idx];
            ensure!(!layer.locked, "Unlock the layer first");
            let mut seen = BTreeSet::new();
            ensure!(!curves.is_empty(), "No curves");
            for c in curves {
                ensure!(
                    seen.insert((c.node_id, c.channel, c.axis)),
                    "Repeated curve in batch"
                );
                let n = layer.curves.len();
                layer
                    .curves
                    .retain(|old| !old.matches(c.node_id, c.channel, c.axis));
                if c.keys.is_empty() {
                    ensure!(layer.curves.len() < n, "No such curve");
                } else {
                    layer.curves.push(c);
                }
            }
            layer.curves.sort_by_key(|c| (c.node_id, c.channel, c.axis));
            Ok(())
        })
    }
    pub fn set_arc(&mut self, revision: u64, e: ArcEdit) -> Result<()> {
        let stack = self.stack().context("Add a layer first")?;
        let idx = stack.layer_index(e.layer_id)?;
        let l = &stack.layers[idx];
        ensure!(
            e.replace
                || !l
                    .curves
                    .iter()
                    .any(|v| v.node_id == e.node_id && v.channel == Channel::IkTarget),
            "Use a fresh layer or replace=true to replace all XYZ target curves"
        );
        let chain = self
            .content
            .chains
            .iter()
            .find(|c| c.tip_id == e.node_id && c.enabled)
            .context("Choose an active IK tip")?;
        ensure!(
            e.bend_m.is_finite()
                && e.from_seconds >= 0.
                && e.to_seconds <= self.duration()
                && e.from_seconds < e.to_seconds,
            "Invalid arc range or bend"
        );
        let [x1, x2] = e.handles_x.unwrap_or([1. / 3., 2. / 3.]);
        let lower = Stack {
            layers: stack.layers[..idx].to_vec(),
            next_id: stack.next_id,
        };
        let endpoint = |t| {
            if l.blend == Blend::Additive {
                return Vec3::ZERO;
            }
            let mut g = chain.sample(self.clip_id, self.content.sample_time(self.clip_id, t));
            lower.goal(t, e.node_id, &mut g);
            g.target
        };
        let a = endpoint(e.from_seconds);
        let b = endpoint(e.to_seconds);
        let curves = (0..3)
            .map(|axis| {
                let bend = e.bend_m[axis] * (4. / 3.);
                let handles = [
                    [x1, a.lerp(b, 1. / 3.)[axis] + bend],
                    [x2, a.lerp(b, 2. / 3.)[axis] + bend],
                ];
                Curve {
                    node_id: e.node_id,
                    axis,
                    channel: Channel::IkTarget,
                    bounded: true,
                    keys: vec![
                        Key {
                            time_seconds: e.from_seconds,
                            value: a[axis],
                            mode: Mode::Bezier,
                            handles: Some(handles),
                        },
                        Key {
                            time_seconds: e.to_seconds,
                            value: b[axis],
                            mode: Mode::Linear,
                            handles: None,
                        },
                    ],
                }
            })
            .collect();
        self.set_curves(revision, e.layer_id, curves)
    }
}
