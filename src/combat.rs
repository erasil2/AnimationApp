//! Per-clip combat markers and swept blade checks against spherical targets.
use crate::core::{EditState, Pose, Project, Rig};
use anyhow::{Context, Result, ensure};
use glam::Vec3;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub time_seconds: f32,
    pub name: String,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub name: String,
    pub node_id: Option<usize>,
    pub center_m: Vec3,
    pub radius_m: f32,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Attack {
    pub start: f32,
    pub active_start: f32,
    pub active_end: f32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_windows: Vec<[f32; 2]>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub markers_only: bool,
    pub end: f32,
    pub prop_id: Option<usize>,
    pub guard_m: Vec3,
    pub tip_m: Vec3,
    pub radius_m: f32,
    pub events: Vec<Event>,
    pub targets: Vec<Target>,
}

impl Attack {
    pub fn preset(p: &Project) -> Self {
        let d = p.duration();
        Self {
            start: 0.,
            active_start: d * 0.36,
            active_end: d * 0.58,
            extra_windows: vec![],
            markers_only: false,
            end: d,
            prop_id: (!p.content.props.is_empty()).then_some(0),
            guard_m: Vec3::Y * 0.135,
            tip_m: Vec3::Y * 0.916,
            radius_m: 0.035,
            events: vec![Event {
                time_seconds: d * 0.48,
                name: "Impact".into(),
            }],
            targets: vec![],
        }
    }
    pub fn windows(&self) -> impl Iterator<Item = [f32; 2]> + '_ {
        std::iter::once([self.active_start, self.active_end])
            .chain(self.extra_windows.iter().copied())
            .filter(|_| !self.markers_only)
    }
    pub fn phase(&self, t: f32) -> &'static str {
        if t < self.start || t > self.end {
            "outside"
        } else if self.markers_only {
            "markers"
        } else if t < self.active_start {
            "windup"
        } else if self.windows().any(|[a, b]| t >= a && t <= b) {
            "active"
        } else {
            "recovery"
        }
    }
    pub fn validate(&self, rig: &Rig, state: &EditState, id: usize) -> Result<()> {
        let d = state.clips.get(id).context("Missing combat clip")?.duration;
        ensure!(
            0. <= self.start
                && self.start <= self.active_start
                && self.active_start < self.active_end
                && self.active_end <= self.end
                && self.end <= d,
            "Invalid windup, active window or recovery"
        );
        ensure!(self.extra_windows.len() <= 127, "Too many hit windows");
        let mut prev = self.active_end;
        for &[a, b] in &self.extra_windows {
            ensure!(
                prev < a && a < b && b <= self.end,
                "Invalid additional hit window"
            );
            prev = b;
        }
        if let Some(i) = self.prop_id {
            ensure!(i < state.props.len(), "Unknown weapon");
        }
        ensure!(
            self.guard_m.is_finite()
                && self.tip_m.is_finite()
                && self.guard_m.distance(self.tip_m) > 1e-5
                && self.guard_m.abs().max_element() <= 1000.
                && self.tip_m.abs().max_element() <= 1000.
                && (0.0..=100.).contains(&self.radius_m),
            "Invalid weapon dimensions"
        );
        let named = |s: &str| !s.trim().is_empty() && s.chars().count() <= 96;
        ensure!(
            self.events.len() <= 256
                && self
                    .events
                    .iter()
                    .all(|e| named(&e.name) && (0.0..=d).contains(&e.time_seconds)),
            "Invalid event name or time"
        );
        ensure!(
            self.targets.len() <= 32
                && self.targets.iter().all(|v| named(&v.name)
                    && v.node_id
                        .is_none_or(|i| rig.nodes.get(i).is_some_and(|n| n.joint))
                    && v.center_m.is_finite()
                    && v.center_m.abs().max_element() <= 100000.
                    && v.radius_m > 0.
                    && v.radius_m <= 100.),
            "Invalid target, node or radius"
        );
        Ok(())
    }
    pub fn blade(&self, p: &Project, pose: &Pose) -> Result<[Vec3; 2]> {
        let weapon = p
            .content
            .props
            .get(self.prop_id.context("Attach and choose a weapon")?)
            .context("Choose a weapon")?;
        let m = weapon.matrix(p.rig()?, pose);
        Ok([self.guard_m, self.tip_m].map(|v| m.transform_point3(v)))
    }
}
impl Target {
    pub fn center(&self, pose: &Pose) -> Vec3 {
        self.node_id.map_or(self.center_m, |i| {
            pose.world[i].transform_point3(self.center_m)
        })
    }
}
impl EditState {
    pub fn remove_item(&mut self, i: usize) {
        self.props.remove(i);
        for a in self.attacks.values_mut() {
            if let Some(id) = a.prop_id {
                a.prop_id = match id.cmp(&i) {
                    std::cmp::Ordering::Equal => None,
                    std::cmp::Ordering::Greater => Some(id - 1),
                    _ => Some(id),
                };
            }
        }
    }
}
#[derive(Serialize)]
pub struct Trace {
    pub time_seconds: f32,
    pub guard_m: Vec3,
    pub tip_m: Vec3,
    pub grip_m: Vec3,
    pub phase: &'static str,
    pub tip_speed_m_s: Option<f32>,
}
#[derive(Serialize)]
pub struct Hit {
    pub target_index: usize,
    pub target: String,
    pub first_seconds: f32,
    pub last_seconds: f32,
    pub point_m: Vec3,
    pub blade_fraction: f32,
}
#[derive(Serialize)]
pub struct Report {
    pub revision: u64,
    pub clip_id: usize,
    pub samples: Vec<Trace>,
    pub hits: Vec<Hit>,
    pub peak_tip_m_s: f32,
    pub peak_seconds: f32,
    pub attack: Attack,
    pub sweep_fps: u32,
}
fn closest([a, b]: [Vec3; 2]) -> (f32, Vec3) {
    let d = b - a;
    let f = (-a.dot(d) / d.length_squared().max(1e-18)).clamp(0., 1.);
    (f, a + d * f)
}
// Segment endpoints are relative to the sphere centre. A point on the
// segment cannot approach faster than the faster endpoint. Prune intervals
// with that lower bound, then locate the first actual overlap.
fn entry(a: [Vec3; 2], b: [Vec3; 2], radius: f32, depth: u8) -> Option<f32> {
    let nearest = closest(a).1;
    let distance = nearest.length();
    if distance <= radius {
        return Some(0.);
    }
    let travel = a[0].distance(b[0]).max(a[1].distance(b[1]));
    if distance > radius + travel {
        return None;
    }
    // All four endpoints outside a common supporting plane imply a miss
    // over the entire linear sweep, even for nearly tangent motion.
    if a.iter()
        .chain(&b)
        .all(|v| nearest.dot(*v) > (radius + 1e-6) * distance)
    {
        return None;
    }
    if depth == 0 || travel < 1e-6 {
        return (closest(b).1.length() <= radius).then_some(1.);
    }
    let mid = [a[0].lerp(b[0], 0.5), a[1].lerp(b[1], 0.5)];
    entry(a, mid, radius, depth - 1)
        .map(|t| t * 0.5)
        .or_else(|| entry(mid, b, radius, depth - 1).map(|t| 0.5 + t * 0.5))
}
impl Project {
    pub fn attack(&self) -> Option<&Attack> {
        self.clip_id.and_then(|id| self.content.attacks.get(&id))
    }
    pub fn set_attack(&mut self, revision: u64, mut track: Option<Attack>) -> Result<()> {
        self.check_revision(revision)?;
        ensure!(
            !self.has_window_preview() && !self.has_pose_overrides(),
            "Finish pending edits first"
        );
        let id = self.clip_id.context("Select a clip")?;
        let mut next = self.content.clone();
        if let Some(a) = &mut track {
            a.events
                .sort_by(|a, b| a.time_seconds.total_cmp(&b.time_seconds));
            next.attacks.insert(id, a.clone());
        } else {
            ensure!(next.attacks.remove(&id).is_some(), "No combat track");
        }
        next.validate(self.rig()?)?;
        self.commit(next);
        Ok(())
    }
    pub fn weapon_report(&self, attack: Attack, fps: u32) -> Result<Report> {
        let id = self.clip_id.context("Select a clip")?;
        let rig = self.rig()?;
        attack.validate(rig, &self.content, id)?;
        let prop = &self.content.props[attack.prop_id.context("Choose a weapon")?];
        let radius = attack.radius_m * prop.scale;
        let hz = fps.max(120);
        let n = ((attack.end - attack.start) * hz as f32).ceil() as usize;
        ensure!(
            (1..=240).contains(&fps) && (1..=3600).contains(&n),
            "Choose a shorter attack or a lower sampling rate (120–240 Hz, up to 3600 intervals)"
        );
        let mut times: Vec<_> = (0..n)
            .map(|i| attack.start + (attack.end - attack.start) * (i as f32 / n as f32))
            .collect();
        times.push(attack.end);
        times.extend(attack.windows().flatten());
        times.extend(
            attack
                .events
                .iter()
                .map(|e| e.time_seconds)
                .filter(|t| *t >= attack.start && *t <= attack.end),
        );
        times.sort_by(f32::total_cmp);
        times.dedup();
        let mut samples: Vec<Trace> = Vec::new();
        let mut hits: Vec<Hit> = Vec::new();
        let mut prev_centers: Vec<Vec3> = Vec::new();
        let mut peak = 0.;
        let mut peak_seconds = attack.start;
        let mut last = vec![None::<usize>; attack.targets.len()];
        for t in times {
            let pose = self.pose(Some(id), t)?;
            let [guard_m, tip_m] = attack.blade(self, &pose)?;
            let grip_m = prop.matrix(rig, &pose).w_axis.truncate();
            let centers: Vec<_> = attack.targets.iter().map(|v| v.center(&pose)).collect();
            let mut speed = None;
            if let Some(prev) = samples.last() {
                let dt = t - prev.time_seconds;
                if dt > 1e-5 {
                    let v = tip_m.distance(prev.tip_m) / dt;
                    speed = Some(v);
                    if v > peak {
                        peak = v;
                        peak_seconds = t;
                    }
                }
                if attack
                    .windows()
                    .any(|[a, b]| prev.time_seconds >= a && t <= b)
                {
                    for (k, target) in attack.targets.iter().enumerate() {
                        let r = radius + target.radius_m;
                        let a = [prev.guard_m, prev.tip_m].map(|v| v - prev_centers[k]);
                        let b = [guard_m, tip_m].map(|v| v - centers[k]);
                        if let Some(u) = entry(a, b, r, 14) {
                            let exit = 1. - entry(b, a, r, 14).unwrap_or(1. - u);
                            let start = prev.time_seconds + u * dt;
                            let end = prev.time_seconds + exit.max(u) * dt;
                            if let Some(j) = last[k]
                                && start <= hits[j].last_seconds + 1e-5
                            {
                                hits[j].last_seconds = end;
                            } else {
                                let (blade_fraction, point) =
                                    closest([a[0].lerp(b[0], u), a[1].lerp(b[1], u)]);
                                last[k] = Some(hits.len());
                                hits.push(Hit {
                                    target_index: k,
                                    target: target.name.clone(),
                                    first_seconds: start,
                                    last_seconds: end,
                                    point_m: point + prev_centers[k].lerp(centers[k], u),
                                    blade_fraction,
                                });
                            }
                        }
                    }
                }
            }
            samples.push(Trace {
                time_seconds: t,
                guard_m,
                tip_m,
                grip_m,
                phase: attack.phase(t),
                tip_speed_m_s: speed,
            });
            prev_centers = centers;
        }
        hits.sort_by(|a, b| a.first_seconds.total_cmp(&b.first_seconds));
        Ok(Report {
            revision: self.revision,
            clip_id: id,
            samples,
            hits,
            peak_tip_m_s: peak,
            peak_seconds,
            attack,
            sweep_fps: hz,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dynamics_swept_crossing_between_free_blades() {
        let a = [Vec3::new(-2., -1., 0.), Vec3::new(-2., 1., 0.)];
        let b = [Vec3::new(2., -1., 0.), Vec3::new(2., 1., 0.)];
        let t = entry(a, b, 0.01, 14).unwrap();
        assert!((t - 0.4975).abs() < 0.0001);
        assert!(entry(a.map(|v| v + Vec3::Z), b.map(|v| v + Vec3::Z), 0.1, 14).is_none());
        assert_eq!(entry(a, a, 2., 14), Some(0.));
    }
}
