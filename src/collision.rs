//! Directional, per-joint collision limits. Geometry and math are shared by
//! interactive edits, clip analysis and the headless MCP server.
use crate::core::{EditState, ExportSnapshot, Node, Pose, Project, Rig, Skin, Surface};
use anyhow::{Result, ensure};
use glam::{Mat4, Vec3};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

mod bone;
mod round;
#[cfg(feature = "desktop")]
pub use bone::Kind;
pub use bone::{Hitbox, bone_tips};
pub const STUD: f32 = 0.28;
const EPS: f32 = 1e-6;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Setting {
    pub part: usize,
    pub targets: Vec<usize>,
    pub percent: f32,
    pub enabled: bool,
}
impl Setting {
    pub fn validate(&self, rig: &Rig) -> Result<()> {
        let joint = |n: usize| rig.nodes.get(n).is_some_and(|v| v.joint);
        ensure!(
            joint(self.part) && self.targets.iter().all(|&t| joint(t) && t != self.part),
            "Select distinct joints for each collision pair"
        );
        ensure!(
            !self.enabled || !self.targets.is_empty(),
            "Выберите хотя бы одно тело для проверки"
        );
        ensure!(
            self.targets.iter().collect::<BTreeSet<_>>().len() == self.targets.len(),
            "Duplicate collision target"
        );
        ensure!(
            (0.0..=100.).contains(&self.percent),
            "Допустимая глубина от 0 до 100%"
        );
        Ok(())
    }
}
impl EditState {
    pub fn collisions_on(&self) -> bool {
        self.collisions.values().any(|s| s.enabled)
    }
}
impl Project {
    pub fn configure_collisions(&mut self, rev: u64, settings: Vec<Setting>) -> Result<()> {
        self.edit_contacts(rev, settings, Vec::new())
    }
}

#[derive(Clone, Copy, Serialize)]
pub struct Shape {
    pub center: Vec3,
    pub half: Vec3,
    pub fallback: bool,
}
pub fn shapes(nodes: &[Node], skins: &[Skin], surfaces: &[Surface]) -> Vec<Shape> {
    let mut bounds =
        vec![(Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY)); nodes.len()];
    for s in surfaces {
        let Some(skin) = s.skin.map(|i| &skins[i]) else {
            continue;
        };
        for (&p, w) in s.positions.iter().zip(&s.weights) {
            if let Some(&(i, _)) = w.iter().max_by(|a, b| a.1.total_cmp(&b.1)) {
                let local = skin.inverse_bind[i].transform_point3(p);
                let (lo, hi) = &mut bounds[skin.joints[i]];
                *lo = lo.min(local);
                *hi = hi.max(local);
            }
        }
    }
    let mut ends = vec![Vec3::ZERO; nodes.len()];
    for node in nodes.iter().filter(|n| n.joint) {
        if let Some(p) = node.parent {
            let offset = Vec3::from(node.rest.translation);
            if offset.length_squared() > ends[p].length_squared() {
                ends[p] = offset;
            }
        }
    }
    bounds
        .into_iter()
        .enumerate()
        .map(|(i, (a, b))| {
            if a.is_finite() && (b - a).length_squared() > 1e-10 {
                Shape {
                    center: (a + b) * 0.5,
                    half: ((b - a) * 0.5).max(Vec3::splat(0.0005)),
                    fallback: false,
                }
            } else {
                let tip = ends[i];
                let r = (tip
                    .length()
                    .max(Vec3::from(nodes[i].rest.translation).length())
                    * 0.12)
                    .clamp(0.01, 0.1);
                Shape {
                    center: tip * 0.5,
                    half: (tip.abs() * 0.5).max(Vec3::splat(r)),
                    fallback: true,
                }
            }
        })
        .collect()
}

#[derive(Clone, Copy, Debug)]
pub struct Hull {
    pub round: bool,
    pub center: Vec3,
    pub edges: [Vec3; 3],
}
impl Shape {
    pub fn world(&self, m: Mat4) -> Hull {
        Hull {
            round: false,
            center: m.transform_point3(self.center),
            edges: [
                m.x_axis.truncate() * self.half.x,
                m.y_axis.truncate() * self.half.y,
                m.z_axis.truncate() * self.half.z,
            ],
        }
    }
}
impl Hull {
    fn radius(&self, n: Vec3) -> f32 {
        let projected = Vec3::from(self.edges.map(|e| n.dot(e)));
        if self.round {
            projected.length()
        } else {
            projected.abs().element_sum()
        }
    }
    fn change(&self, b: &Self) -> f32 {
        (0..3).map(|i| self.edges[i].distance(b.edges[i])).sum()
    }
    fn size(&self) -> f32 {
        self.edges
            .iter()
            .map(|v| v.length())
            .fold(f32::INFINITY, f32::min)
            .max(1e-5)
    }
    fn normals(&self) -> [Vec3; 3] {
        let [x, y, z] = self.edges;
        [y.cross(z), z.cross(x), x.cross(y)]
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Hit {
    pub part: usize,
    pub target: usize,
    pub depth_studs: f32,
    pub size_studs: f32,
    pub percent: f32,
    pub limit_percent: f32,
    pub limit_studs: f32,
    pub exceeded: bool,
    pub normal: Vec3,
}
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Interval {
    pub start: f32,
    pub end: f32,
    pub time_seconds: f32,
    #[serde(flatten)]
    pub hit: Hit,
}
#[derive(Clone, Copy)]
struct Pair {
    a: usize,
    b: usize,
    limit: f32,
}
type Frame = Vec<Hull>;
fn pairs(state: &EditState) -> Vec<Pair> {
    state
        .collisions
        .values()
        .filter(|s| s.enabled)
        .flat_map(|s| {
            s.targets.iter().map(move |&b| Pair {
                a: s.part,
                b,
                limit: s.percent,
            })
        })
        .collect()
}
fn frame(rig: &Rig, state: &EditState, p: &Pose) -> Frame {
    p.world
        .iter()
        .enumerate()
        .map(|(i, &m)| state.hull(rig, i, m))
        .collect()
}
impl Pair {
    fn delta(self, f: &Frame) -> Vec3 {
        f[self.a].center - f[self.b].center
    }
    fn direction(self, f: &Frame, g: &Frame) -> Vec3 {
        if f[self.a].change(&g[self.a]) + f[self.b].change(&g[self.b]) > EPS {
            return Vec3::ZERO;
        }
        (self.delta(g) - self.delta(f)).normalize_or_zero()
    }
    // Separating axes for two transformed boxes. For translation, cast back
    // from the current centre along the relative trajectory to first contact.
    fn test(self, f: &Frame, dir: Vec3) -> Option<Hit> {
        let a = &f[self.a];
        let b = &f[self.b];
        let d = self.delta(f);
        if a.round || b.round {
            let (depth, normal) = round::contact(a, b, d, dir)?;
            let width = 2. * a.radius(if dir == Vec3::ZERO { normal } else { dir });
            return self.hit(depth, normal, width);
        }
        let cross = a
            .edges
            .into_iter()
            .flat_map(|x| b.edges.map(move |y| x.cross(y)));
        let mut depth = f32::INFINITY;
        let mut normal = Vec3::ZERO;
        let mut back = f32::INFINITY;
        let mut entry = Vec3::ZERO;
        for raw in a.normals().into_iter().chain(b.normals()).chain(cross) {
            if raw.length_squared() < 1e-20 {
                continue;
            }
            let n = raw.normalize();
            let r = a.radius(n) + b.radius(n);
            let dist = d.dot(n);
            let overlap = r - dist.abs();
            if overlap <= EPS {
                return None;
            }
            if overlap < depth {
                depth = overlap;
                normal = if dist < 0. { -n } else { n };
            }
            let v = dir.dot(n);
            if v.abs() > 1e-6 {
                let t = (r + dist * v.signum()) / v.abs();
                if t < back {
                    back = t;
                    entry = -n * v.signum();
                }
            }
        }
        let width = if back.is_finite() {
            depth = back;
            normal = entry;
            2. * a.radius(dir)
        } else {
            2. * a.radius(normal)
        };
        self.hit(depth, normal, width)
    }
    fn hit(self, depth: f32, normal: Vec3, width: f32) -> Option<Hit> {
        if width <= EPS || !depth.is_finite() {
            return None;
        }
        let allowed = width * self.limit / 100.;
        Some(Hit {
            part: self.a,
            target: self.b,
            depth_studs: depth / STUD,
            size_studs: width / STUD,
            percent: 100. * depth / width,
            limit_percent: self.limit,
            limit_studs: allowed / STUD,
            exceeded: self.limit < 100. && depth > allowed + EPS,
            normal,
        })
    }
    // Interval of a swept linear chord inside all separating slabs. This
    // catches a very short corner cut even if both ends are disjoint.
    fn chord(self, f: &Frame, g: &Frame) -> bool {
        let a = &f[self.a];
        let b = &f[self.b];
        let d = self.delta(f);
        let v = self.delta(g) - d;
        if a.round || b.round {
            return round::sweep_possible(a, b, d, d + v, v.length());
        }
        let mut enter = 0f32;
        let mut exit = 1f32;
        let cross = a
            .edges
            .into_iter()
            .flat_map(|x| b.edges.map(move |y| x.cross(y)));
        for raw in a.normals().into_iter().chain(b.normals()).chain(cross) {
            if raw.length_squared() < 1e-20 {
                continue;
            }
            let n = raw.normalize();
            let r = a.radius(n) + b.radius(n) - EPS;
            let dist = n.dot(d);
            let speed = n.dot(v);
            if speed.abs() <= 1e-10 {
                if dist.abs() >= r {
                    return false;
                }
            } else {
                let t1 = (-r - dist) / speed;
                let t2 = (r - dist) / speed;
                enter = enter.max(t1.min(t2));
                exit = exit.min(t1.max(t2));
                if enter >= exit {
                    return false;
                }
            }
        }
        enter > 0. && exit < 1.
    }
    fn needs_split(self, f: &Frame, g: &Frame) -> bool {
        let a = &f[self.a];
        let b = &f[self.b];
        let rotation = a.change(&g[self.a]) + b.change(&g[self.b]);
        let motion = self.delta(g) - self.delta(f);
        let extent = a.size().min(b.size());
        let travel = rotation + motion.length();
        if travel <= EPS {
            return false;
        }
        if travel <= extent * 0.24 {
            if rotation <= EPS {
                return self.chord(f, g);
            }
            // Bound how far a supporting face could move between samples.
            // Near a grazing rotation, refine only the still-uncertain gap.
            if travel < extent * 0.001
                || self.test(f, Vec3::ZERO).is_some()
                || self.test(g, Vec3::ZERO).is_some()
            {
                return false;
            }
            let d = self.delta(f);
            for raw in a.normals().into_iter().chain(b.normals()) {
                let axis = raw.normalize_or_zero();
                if d.dot(axis).abs() - a.radius(axis) - b.radius(axis) > travel {
                    return false;
                }
            }
            return true;
        }
        // Broad phase for long sweeps outside the target.
        let n = self.delta(f).normalize_or_zero();
        self.delta(f).dot(n).min(self.delta(g).dot(n))
            <= a.radius(n) + b.radius(n) + rotation + extent * 0.1
    }
}

struct Walk<'a, F> {
    path: F,
    pairs: &'a [Pair],
    budget: usize,
}
impl<F: Fn(f32) -> Result<Frame>> Walk<'_, F> {
    fn visit(
        &mut self,
        left: f32,
        a: &Frame,
        right: f32,
        b: &Frame,
        depth: u8,
        step: &mut impl FnMut(f32, &Frame, f32, &Frame) -> Result<bool>,
    ) -> Result<bool> {
        ensure!(
            self.budget > 0,
            "Слишком большая траектория. Сократите диапазон или число пар."
        );
        self.budget -= 1;
        let mid = left + (right - left) * 0.5;
        if depth < 22 && mid > left && mid < right && self.pairs.iter().any(|p| p.needs_split(a, b))
        {
            let m = (self.path)(mid)?;
            if self.visit(left, a, mid, &m, depth + 1, step)? {
                return Ok(true);
            }
            return self.visit(mid, &m, right, b, depth + 1, step);
        }
        step(left, a, right, b)
    }
    fn run(
        &mut self,
        points: &[f32],
        mut step: impl FnMut(f32, &Frame, f32, &Frame) -> Result<bool>,
    ) -> Result<()> {
        let mut a = (self.path)(points[0])?;
        for w in points.windows(2) {
            let b = (self.path)(w[1])?;
            if self.visit(w[0], &a, w[1], &b, 0, &mut step)? {
                break;
            }
            a = b;
        }
        Ok(())
    }
}

pub fn limit(rig: &Rig, state: &EditState, pose: impl Fn(f32) -> Result<Pose>) -> Result<f32> {
    let pairs: Vec<_> = pairs(state)
        .into_iter()
        .filter(|p| p.limit < 100.)
        .collect();
    if pairs.is_empty() {
        return Ok(1.);
    }
    let path = |t| Ok(frame(rig, state, &pose(t)?));
    let start = path(0.)?;
    let mut allowed = 1.;
    let points: Vec<_> = (0..=8).map(|i| i as f32 / 8.).collect();
    let mut walk = Walk {
        path: &path,
        pairs: &pairs,
        budget: 100_000,
    };
    walk.run(&points, |left, a, right, b| {
        for &p in &pairs {
            let dir = p.direction(a, b);
            let Some(hit) = p.test(b, dir) else {
                continue;
            };
            if !hit.exceeded {
                continue;
            }
            // An existing overlap must allow retreat. On a thin part the
            // shortest normal can stay constant across the entire obstacle.
            // Compare both exits along the actual translation in that case.
            if p.test(&start, Vec3::ZERO).is_some()
                && let (Some(old), Some(new)) = (p.test(a, Vec3::ZERO), p.test(b, Vec3::ZERO))
                && new.depth_studs <= old.depth_studs + EPS
                && (dir == Vec3::ZERO
                    || new.depth_studs < old.depth_studs - EPS
                    || p.test(a, -dir)
                        .zip(p.test(a, dir))
                        .is_some_and(|(ahead, behind)| ahead.depth_studs <= behind.depth_studs))
            {
                continue;
            }
            let mut lo = left;
            let mut hi = right;
            for _ in 0..20 {
                let mid = (lo + hi) * 0.5;
                if p.test(&path(mid)?, dir).is_some_and(|h| h.exceeded) {
                    hi = mid;
                } else {
                    lo = mid;
                }
            }
            allowed = f32::min(allowed, lo);
        }
        Ok(allowed < 1.)
    })?;
    Ok(allowed)
}

impl Project {
    pub fn contacts_at(&self, pose: &Pose) -> Vec<Hit> {
        let Ok(rig) = self.rig() else {
            return vec![];
        };
        if !self.content.collisions_on() {
            return vec![];
        }
        let f = frame(rig, &self.content, pose);
        let active = pairs(&self.content);
        if !active.iter().any(|p| p.test(&f, Vec3::ZERO).is_some()) {
            return vec![];
        }
        let baseline = |time| {
            Self::evaluate(
                rig,
                &self.content,
                self.clip_id,
                time,
                &BTreeMap::new(),
                Preview::default(),
            )
            .ok()
            .map(|a| frame(rig, &self.content, &a))
        };
        // A local override or an in-progress gesture has a different origin
        // than playback. Keep its actual travel direction for the HUD and MCP.
        let start = baseline(self.time);
        let earlier = if self.time > 0. {
            baseline((self.time - 1. / 480.).max(0.))
        } else {
            None
        };
        active
            .into_iter()
            .filter_map(|p| {
                let origin = start
                    .as_ref()
                    .filter(|g| {
                        p.delta(g).distance(p.delta(&f)) > EPS
                            || g[p.a].change(&f[p.a]) + g[p.b].change(&f[p.b]) > EPS
                    })
                    .or_else(|| {
                        self.collision_origin
                            .as_ref()
                            .filter(|(clip, t, _)| *clip == self.clip_id && *t == self.time)
                            .map(|v| &v.2)
                    })
                    .or(earlier.as_ref());
                let dir = origin.map_or(Vec3::ZERO, |a| p.direction(a, &f));
                p.test(&f, dir)
            })
            .collect()
    }
    pub(crate) fn motion_start(&self) -> Option<(Option<usize>, f32, Vec<Hull>)> {
        if !self.content.collisions_on() {
            return None;
        }
        Some((
            self.clip_id,
            self.time,
            frame(
                self.rig().ok()?,
                &self.content,
                &self.pose(self.clip_id, self.time).ok()?,
            ),
        ))
    }
}
impl ExportSnapshot {
    pub fn scan(&self, clip: usize, from: f32, to: f32, fps: u32) -> Result<Vec<Interval>> {
        let c = self.clip(clip)?;
        ensure!(
            (1..=240).contains(&fps) && from >= 0. && from <= to && to <= c.duration,
            "Invalid collision scan range or FPS"
        );
        let pairs = pairs(&self.content);
        if pairs.is_empty() {
            return Ok(vec![]);
        }
        let steps = ((to - from) * fps as f32 * 8.).ceil().max(1.) as usize;
        ensure!(steps <= 500_000, "Сократите диапазон проверки");
        let mut points: Vec<_> = (0..=steps)
            .map(|i| from + (to - from) * (i as f32 / steps as f32))
            .collect();
        points[steps] = to;
        if let Some(body) = self.content.bodies.get(&clip).filter(|b| b.enabled) {
            points.extend(body.shifts.iter().map(|s| s.time_seconds));
            for pin in &body.contacts {
                points.extend([
                    pin.from_seconds - pin.ramp_seconds,
                    pin.from_seconds,
                    pin.to_seconds,
                    pin.to_seconds + pin.ramp_seconds,
                ]);
            }
        }
        if let Some(stack) = self.content.graphs.get(&clip) {
            points.extend(stack.times());
        }
        for track in &c.tracks {
            points.extend_from_slice(&track.times);
        }
        for ch in &self.content.chains {
            if let Some(keys) = ch.keys.get(&clip) {
                points.extend(keys.iter().map(|k| k.time_seconds));
            }
        }
        for ch in &self.content.appendages {
            if let Some(keys) = ch.keys.get(&clip) {
                points.extend(keys.iter().map(|k| k.time_seconds));
            }
        }
        for s in &self.content.transitions {
            if s.clip == clip {
                points.extend([s.from, s.to]);
            }
        }
        points.retain(|&t| t >= from && t <= to);
        points.sort_unstable_by(f32::total_cmp);
        points.dedup();
        // Very closely spaced keys still get interior samples, including
        // cubic excursions that return to the same endpoint.
        if points.len() < 200_000 {
            let mut refined = Vec::with_capacity(points.len() * 2);
            for w in points.windows(2) {
                refined.push(w[0]);
                if (w[1] - w[0]) * (fps as f32) < 0.12 {
                    for k in 1..4 {
                        refined.push(w[0] + (w[1] - w[0]) * k as f32 * 0.25);
                    }
                }
            }
            refined.push(to);
            refined.dedup();
            points = refined;
        }
        if points.len() == 1 {
            points.push(to);
        }
        let path = |t| Ok(frame(&self.rig, &self.content, &self.pose(clip, t)?));
        let mut walk = Walk {
            path: &path,
            pairs: &pairs,
            budget: 1_000_000,
        };
        let mut active: BTreeMap<usize, Interval> = BTreeMap::new();
        let mut out = vec![];
        walk.run(&points, |left, a, right, b| {
            for (idx, &pair) in pairs.iter().enumerate() {
                let direction = pair.direction(a, b);
                let sample = |time: f32,
                              h: Option<Hit>,
                              active: &mut BTreeMap<usize, Interval>,
                              out: &mut Vec<Interval>| {
                    if let Some(v) = active.get(&idx)
                        && h.is_none_or(|hit| hit.exceeded != v.hit.exceeded)
                    {
                        out.push(active.remove(&idx).unwrap());
                    }
                    if let Some(hit) = h {
                        let v = active.entry(idx).or_insert(Interval {
                            start: time,
                            end: time,
                            time_seconds: time,
                            hit,
                        });
                        v.end = time;
                        if hit.percent > v.hit.percent {
                            v.hit = hit;
                            v.time_seconds = time;
                        }
                    }
                };
                if left == from {
                    sample(left, pair.test(a, direction), &mut active, &mut out);
                }
                let h = pair.test(b, direction);
                let prev = active.get(&idx).map(|v| v.hit.exceeded);
                if h.map(|v| v.exceeded) != prev && right > left {
                    let (mut l, mut r) = (left, right);
                    for _ in 0..12 {
                        let t = (l + r) * 0.5;
                        if pair.test(&path(t)?, direction).map(|v| v.exceeded) == prev {
                            l = t;
                        } else {
                            r = t;
                        }
                    }
                    sample(l, pair.test(&path(l)?, direction), &mut active, &mut out);
                    sample(r, pair.test(&path(r)?, direction), &mut active, &mut out);
                }
                sample(right, h, &mut active, &mut out);
            }
            Ok(false)
        })?;
        out.extend(active.into_values());
        out.sort_by(|a, b| {
            a.start
                .total_cmp(&b.start)
                .then(a.hit.part.cmp(&b.hit.part))
                .then(a.hit.target.cmp(&b.hit.target))
        });
        Ok(out)
    }
}

use crate::core::{LocalTransform, PoseEdit, Preview};
use crate::ik::Goal;
use crate::keys::KeyOperation;
use glam::Quat;
use std::sync::Arc;

fn blend(edit: PoseEdit, a: LocalTransform, t: f32) -> PoseEdit {
    let lerp = |v: [f32; 3], u: [f32; 3]| Vec3::from(v).lerp(u.into(), t).to_array();
    PoseEdit {
        node_id: edit.node_id,
        translation: edit.translation.map(|u| lerp(a.translation, u)),
        scale: edit.scale.map(|u| lerp(a.scale, u)),
        rotation: edit.rotation.map(|q| {
            Quat::from_array(a.rotation)
                .normalize()
                .slerp(Quat::from_array(q).normalize(), t)
                .normalize()
                .to_array()
        }),
    }
}
fn merge(map: &mut BTreeMap<usize, PoseEdit>, e: PoseEdit) {
    let v = map.entry(e.node_id).or_insert(e);
    v.translation = e.translation.or(v.translation);
    v.rotation = e.rotation.or(v.rotation);
    v.scale = e.scale.or(v.scale);
}
impl Project {
    pub fn guarded_edits(
        &self,
        clip: Option<usize>,
        time: f32,
        edits: &mut [PoseEdit],
    ) -> Result<f32> {
        if !self.content.collisions_on() {
            return Ok(1.);
        }
        let rig = self.rig()?;
        for e in edits.iter() {
            e.validate(rig)?;
        }
        let start = self.pose(clip, time)?;
        let factor = limit(rig, &self.content, |t| {
            let mut map = self.overrides.clone();
            for &edit in edits.iter() {
                merge(&mut map, blend(edit, start.authored[edit.node_id], t));
            }
            Self::evaluate(rig, &self.content, clip, time, &map, Preview::default())
        })?;
        if factor < 1. {
            for e in edits {
                *e = blend(*e, start.authored[e.node_id], factor);
            }
        }
        Ok(factor)
    }
    pub fn guard_keys(&self, id: usize, ops: &mut [KeyOperation]) -> Result<()> {
        if !self.content.collisions_on() {
            return Ok(());
        }
        let mut groups = BTreeMap::<u32, Vec<usize>>::new();
        for (i, v) in ops.iter().enumerate() {
            if let KeyOperation::Upsert { time_seconds, .. } = v {
                crate::keys::valid_time(*time_seconds)?;
                groups.entry(time_seconds.to_bits()).or_default().push(i);
            }
        }
        for (bits, indices) in groups {
            let mut edits: Vec<_> = indices
                .iter()
                .map(|&i| match ops[i] {
                    KeyOperation::Upsert { pose, .. } => pose,
                    _ => unreachable!(),
                })
                .collect();
            self.guarded_edits(
                Some(id),
                f32::from_bits(bits).min(self.clip(id)?.duration),
                &mut edits,
            )?;
            for (i, e) in indices.into_iter().zip(edits) {
                if let KeyOperation::Upsert { pose, .. } = &mut ops[i] {
                    *pose = e;
                }
            }
        }
        Ok(())
    }
    pub fn safe_preview(
        &self,
        clip: Option<usize>,
        time: f32,
        mut v: Preview,
    ) -> Result<(Preview, f32)> {
        if !self.content.collisions_on() {
            return Ok((v, 1.));
        }
        let mut fraction = 1.;
        if let Some(edit) = &mut v.local {
            fraction = self.guarded_edits(clip, time, std::slice::from_mut(edit))?;
        }
        if let Some((id, goal)) = v.goal {
            goal.validate()?;
            let chain = self
                .content
                .chains
                .iter()
                .find(|c| c.id == id)
                .ok_or_else(|| anyhow::anyhow!("Unknown chain"))?;
            let start = chain.sample(clip, self.content.sample_time(clip, time));
            let at = |t| Preview {
                goal: Some((
                    id,
                    Goal {
                        target: start.target.lerp(goal.target, t),
                        pole: start.pole.lerp(goal.pole, t),
                    },
                )),
                ..v
            };
            let rig = self.rig()?;
            let t = limit(rig, &self.content, |t| {
                Self::evaluate(rig, &self.content, clip, time, &self.overrides, at(t))
            })?;
            fraction = f32::min(fraction, t);
            if t < 1. {
                v = at(t);
            }
        }
        if let Some((id, values)) = v.appendage {
            let t = self.guard_controller(&self.content, clip, time, id, values)?;
            v.appendage = Some((id, t.0));
            fraction = fraction.min(t.1);
        }
        Ok((v, fraction))
    }

    pub(crate) fn guard_controller(
        &self,
        state: &EditState,
        clip: Option<usize>,
        time: f32,
        id: u64,
        values: crate::appendage::Values,
    ) -> Result<(crate::appendage::Values, f32)> {
        let control = state
            .appendages
            .iter()
            .find(|c| c.id == id)
            .ok_or_else(|| anyhow::anyhow!("Unknown controller"))?;
        control.preset.validate_values(values)?;
        let start = control.sample(clip, state.sample_time(clip, time));
        let sample = |t| crate::appendage::Controller::between(start, values, t);
        let rig = self.rig()?;
        let t = limit(rig, state, |f| {
            Self::evaluate(
                rig,
                state,
                clip,
                time,
                &self.overrides,
                Preview {
                    appendage: Some((id, sample(f))),
                    ..Preview::default()
                },
            )
        })?;
        Ok((if t < 1. { sample(t) } else { values }, t))
    }
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Group {
    pub parts: Vec<usize>,
    pub shift_studs: Vec3,
    pub degrees: Vec3,
    #[serde(default)]
    pub pivot_studs: Option<Vec3>,
}
impl Project {
    // Apply a single world-space transform at the selected roots. Descendants
    // inherit it once. IK targets and poles use the same swept fraction.
    pub fn transform_group(&mut self, revision: u64, group: Group) -> Result<f32> {
        self.check_revision(revision)?;
        ensure!(!self.has_pose_overrides(), "Clear the temporary pose first");
        let id = self
            .clip_id
            .ok_or_else(|| anyhow::anyhow!("Select a clip"))?;
        let rig = self.rig()?;
        let set: BTreeSet<_> = group.parts.into_iter().collect();
        ensure!(
            !set.is_empty()
                && set
                    .iter()
                    .all(|&i| rig.nodes.get(i).is_some_and(|n| n.joint)),
            "Select valid joints"
        );
        ensure!(
            group.shift_studs.is_finite()
                && group.degrees.is_finite()
                && group.degrees.abs().max_element() <= 360.
                && group.pivot_studs.is_none_or(|p| p.is_finite()),
            "Invalid group transform"
        );
        let pose = self.pose(Some(id), self.time)?;
        let pivot = group.pivot_studs.map(|v| v * STUD).unwrap_or_else(|| {
            set.iter()
                .map(|&i| pose.world[i].w_axis.truncate())
                .sum::<Vec3>()
                / set.len() as f32
        });
        let mut roots = vec![];
        for &i in &set {
            let mut parent = rig.nodes[i].parent;
            while let Some(n) = parent {
                if set.contains(&n) {
                    break;
                }
                parent = rig.nodes[n].parent;
            }
            if parent.is_none()
                && !self
                    .content
                    .chains
                    .iter()
                    .any(|c| c.enabled && (c.tip_id == i || c.mid_id == i))
            {
                roots.push(i);
            }
        }
        let make = |t: f32| -> Result<EditState> {
            let mut state = self.content.clone();
            let angle = group.degrees * (t * std::f32::consts::PI / 180.);
            let q = Quat::from_euler(glam::EulerRot::XYZ, angle.x, angle.y, angle.z);
            let m = Mat4::from_translation(pivot + group.shift_studs * (STUD * t))
                * Mat4::from_quat(q)
                * Mat4::from_translation(-pivot);
            let mut ops = Vec::new();
            for &i in &roots {
                let parent = rig.nodes[i]
                    .parent
                    .map_or(Mat4::IDENTITY, |p| pose.world[p]);
                let local = parent.inverse() * m * parent * pose.authored[i].matrix();
                let (_, r, d) = local.to_scale_rotation_translation();
                ops.push(KeyOperation::Upsert {
                    time_seconds: self.time,
                    pose: PoseEdit {
                        node_id: i,
                        translation: Some(d.to_array()),
                        rotation: Some(r.to_array()),
                        scale: None,
                    },
                });
            }
            if !ops.is_empty() {
                Arc::make_mut(&mut state.clips[id]).edit(rig, ops)?;
            }
            for c in &mut state.chains {
                if c.enabled && c.joints().iter().any(|n| set.contains(n)) {
                    let g = c.sample(Some(id), self.sample_time());
                    c.set_goal(
                        Some((id, self.time)),
                        Goal {
                            target: m.transform_point3(g.target),
                            pole: m.transform_point3(g.pole),
                        },
                    )?;
                }
            }
            Ok(state)
        };
        let factor = limit(rig, &self.content, |t| {
            Self::evaluate(
                rig,
                &make(t)?,
                Some(id),
                self.time,
                &self.overrides,
                Preview::default(),
            )
        })?;
        let result = make(factor)?;
        result.validate(rig)?;
        let start = self.motion_start();
        self.commit(result);
        self.collision_origin = start;
        Ok(factor)
    }
}
