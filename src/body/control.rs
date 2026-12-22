use super::*;
use serde::Deserialize;

#[derive(Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ContactRequest {
    pub node_id: usize,
    pub from_seconds: f32,
    pub to_seconds: f32,
    pub ramp_seconds: f32,
    pub support: bool,
    pub lock_rotation: Option<bool>,
    pub point_m: Option<Vec3>,
    pub normal: Option<Vec3>,
    pub project_to_plane: bool,
    pub remove: bool,
}

pub enum Change {
    Setup {
        enabled: bool,
        pelvis: Option<usize>,
        spine: Option<Option<usize>>,
        travel: Option<f32>,
        lean: Option<f32>,
    },
    Mass {
        node: Option<usize>,
        prop: Option<usize>,
        kg: f32,
        center: Option<Vec3>,
    },
    Contact(ContactRequest),
    Shift {
        time: f32,
        point: Option<Vec2>,
        between: Option<[usize; 2]>,
        fraction: Option<f32>,
        remove: bool,
    },
}

impl Project {
    pub fn body_config(&self) -> Option<Body> {
        self.clip_id
            .and_then(|id| self.content.bodies.get(&id).cloned())
            .or_else(|| Body::suggested(self.rig.as_deref()?, &self.content))
    }
    pub fn balance(&self, t: f32) -> Result<Balance> {
        Ok(balance(
            self.rig()?,
            &self.content,
            self.clip_id,
            t,
            &self.pose(self.clip_id, t)?,
        ))
    }
    pub fn change_body(&mut self, revision: u64, change: Change) -> Result<()> {
        self.check_revision(revision)?;
        ensure!(
            !self.has_window_preview() && !self.has_pose_overrides(),
            "Finish pose preview first"
        );
        let rig = self.rig()?;
        let mut next = self.content.clone();
        let clip = self.clip_id.context("Select a clip")?;
        let mut b = self.body_config();
        match change {
            Change::Mass {
                node,
                prop,
                kg,
                center,
            } => match (node, prop) {
                (Some(i), None) => {
                    ensure!(center.is_none(), "Local center is for props");
                    next.masses.insert(i, kg);
                }
                (None, Some(i)) => {
                    let item = next.props.get_mut(i).context("Unknown prop")?;
                    item.mass_kg = kg;
                    if let Some(v) = center {
                        item.mass_center = v;
                    }
                }
                _ => anyhow::bail!("Select exactly one joint or prop"),
            },
            Change::Setup {
                enabled,
                pelvis,
                spine,
                travel,
                lean,
            } => {
                if b.is_none()
                    && let Some(id) = pelvis
                {
                    b = Some(Body {
                        enabled,
                        pelvis: id,
                        spine: None,
                        travel_m: 0.25,
                        lean_deg: 25.,
                        contacts: vec![],
                        shifts: vec![],
                    });
                }
                let cfg = b.as_mut().context("Specify pelvis_id")?;
                if let Some(id) = pelvis {
                    cfg.pelvis = id;
                }
                if let Some(id) = spine {
                    cfg.spine = id;
                }
                if let Some(v) = travel {
                    cfg.travel_m = v;
                }
                if let Some(v) = lean {
                    cfg.lean_deg = v;
                }
                if enabled {
                    ensure!(
                        next.chains
                            .iter()
                            .any(|c| c.enabled && ancestor(rig, cfg.pelvis, c.root_id)),
                        "Configure IK chains below the pelvis first"
                    );
                }
                cfg.enabled = enabled;
            }
            Change::Contact(req) => {
                let cfg = b.as_mut().context("Configure a pelvis first")?;
                let n = cfg.contacts.len();
                cfg.contacts.retain(|v| {
                    v.node_id != req.node_id || (v.from_seconds - req.from_seconds).abs() > 1e-5
                });
                if req.remove {
                    ensure!(n > cfg.contacts.len(), "No such contact");
                } else {
                    ensure!(cfg.enabled, "Enable full body IK first");
                    let mut raw = self.scratch();
                    raw.content.bodies.insert(clip, cfg.clone());
                    let pose = raw.pose(Some(clip), req.from_seconds)?;
                    let id = req.node_id;
                    let m = *pose.world.get(id).context("Unknown node")?;
                    let origin = m.w_axis.truncate();
                    let normal = req
                        .normal
                        .unwrap_or(Vec3::Y)
                        .try_normalize()
                        .context("Use a nonzero normal")?;
                    let lock = req.lock_rotation.unwrap_or(true);
                    ensure!(
                        !req.support || lock,
                        "A planted foot requires rotation lock"
                    );
                    let mut q = rotation(m);
                    let mut offset = Vec3::ZERO;
                    if req.support {
                        if req.normal.is_some() {
                            q = (Quat::from_rotation_arc(q * Vec3::Y, normal) * q).normalize();
                        }
                        let shape = rig.colliders[id];
                        offset = q
                            * (m.to_scale_rotation_translation().0
                                * (shape.center - Vec3::Y * shape.half.y));
                    }
                    let point = if req.project_to_plane {
                        let plane = req.point_m.context("Set point_m for plane projection")?;
                        let start = origin + offset;
                        start + normal * (plane - start).dot(normal)
                    } else {
                        req.point_m.unwrap_or(origin + offset)
                    };
                    let target = point - offset;
                    cfg.contacts.push(Contact {
                        node_id: id,
                        from_seconds: req.from_seconds,
                        to_seconds: req.to_seconds,
                        ramp_seconds: req.ramp_seconds,
                        target_m: target,
                        point_m: point,
                        normal,
                        rotation: lock.then_some(q),
                        support: req.support,
                    });
                    cfg.contacts
                        .sort_by(|a, b| a.from_seconds.total_cmp(&b.from_seconds));
                }
            }
            Change::Shift {
                time,
                point,
                between,
                fraction,
                remove,
            } => {
                let cfg = b.as_mut().context("Configure a pelvis first")?;
                let n = cfg.shifts.len();
                cfg.shifts.retain(|k| (k.time_seconds - time).abs() > 1e-5);
                if remove {
                    ensure!(cfg.shifts.len() != n, "No weight shift at that time");
                } else {
                    ensure!(cfg.enabled, "Enable full body IK first");
                    let target_xz_m = match (point, between, fraction) {
                        (Some(pt), None, None) => pt,
                        (None, Some([left, right]), Some(f)) => {
                            ensure!(
                                left != right && (0.0..=1.).contains(&f),
                                "Use two supports and a fraction from 0 to 1"
                            );
                            let support = |id| {
                                cfg.contact(id, time)
                                    .filter(|c| {
                                        c.support && time >= c.from_seconds && time <= c.to_seconds
                                    })
                                    .map(|c| c.point_m)
                                    .context("Both feet must be planted at the key")
                            };
                            let v = support(left)?.lerp(support(right)?, f);
                            Vec2::new(v.x, v.z)
                        }
                        _ => anyhow::bail!("Use target_xz_m or supports and fraction"),
                    };
                    cfg.shifts.push(Shift {
                        time_seconds: time,
                        target_xz_m,
                    });
                    cfg.shifts
                        .sort_by(|a, b| a.time_seconds.total_cmp(&b.time_seconds));
                }
            }
        }
        if let Some(cfg) = b {
            next.bodies.insert(clip, cfg);
        }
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
        Ok(())
    }
}
