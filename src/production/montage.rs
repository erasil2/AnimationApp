use super::*;
use crate::combat::{Attack, Event};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Debug)]
#[serde(rename_all = "snake_case")]
pub enum RootMode {
    #[default]
    Keep,
    Extract,
    InPlace,
}
#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Part {
    pub clip_id: usize,
    pub from_seconds: f32,
    pub to_seconds: f32,
    pub speed: f32,
    pub blend_seconds: f32,
    pub label: String,
    pub combo: Option<[f32; 2]>,
    pub cancel: Option<[f32; 2]>,
    #[serde(default)]
    pub travel_m: Vec3,
}
#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub name: String,
    pub fps: u32,
    pub root_id: usize,
    pub root_mode: RootMode,
    pub loop_seconds: f32,
    pub parts: Vec<Part>,
}
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Section {
    pub label: String,
    pub start: f32,
    pub end: f32,
    pub blend_seconds: f32,
    pub combo: Option<[f32; 2]>,
    pub cancel: Option<[f32; 2]>,
}
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct RootKey {
    pub time_seconds: f32,
    pub translation_m: Vec3,
    pub yaw_deg: f32,
}
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Sequence {
    pub plan: Plan,
    pub sections: Vec<Section>,
    pub trajectory: Vec<RootKey>,
}
impl Sequence {
    pub fn gates(&self, t: f32) -> (Vec<usize>, Vec<usize>) {
        let open = |v: Option<[f32; 2]>| v.is_some_and(|[a, b]| t >= a && t <= b);
        let mut combo = vec![];
        let mut cancel = vec![];
        for (i, s) in self.sections.iter().enumerate() {
            if open(s.combo) {
                combo.push(i);
            }
            if open(s.cancel) {
                cancel.push(i);
            }
        }
        (combo, cancel)
    }
    pub fn validate(&self, rig: &crate::core::Rig, d: f32) -> Result<()> {
        ensure!(
            self.plan.root_id < rig.nodes.len()
                && self.sections.len() == self.plan.parts.len()
                && (1..=32).contains(&self.sections.len()),
            "Invalid montage"
        );
        for v in &self.sections {
            ensure!(
                v.start >= 0.
                    && v.start < v.end
                    && v.end <= d
                    && v.blend_seconds >= 0.
                    && v.blend_seconds < v.end - v.start,
                "Invalid section"
            );
            for [a, b] in [v.combo, v.cancel].into_iter().flatten() {
                ensure!(
                    v.start <= a && a < b && b <= v.end,
                    "Invalid gameplay window"
                );
            }
        }
        ensure!(
            self.trajectory.len() <= 16097
                && self.trajectory.iter().all(|k| k.translation_m.is_finite()
                    && k.yaw_deg.is_finite()
                    && (0.0..=d).contains(&k.time_seconds))
                && self
                    .trajectory
                    .windows(2)
                    .all(|k| k[0].time_seconds < k[1].time_seconds),
            "Invalid root motion"
        );
        Ok(())
    }
}
impl Part {
    pub fn full(p: &Project, id: usize) -> Result<Self> {
        let c = p.clip(id)?;
        Ok(Self {
            clip_id: id,
            label: c.name.chars().take(64).collect(),
            from_seconds: 0.,
            to_seconds: c.duration,
            speed: 1.,
            blend_seconds: 0.,
            combo: None,
            cancel: None,
            travel_m: Vec3::ZERO,
        })
    }
    fn map(&self, start: f32, t: f32) -> f32 {
        start + (t - self.from_seconds) / self.speed
    }
}
impl Plan {
    pub fn initial(p: &Project) -> Result<Self> {
        let rig = p.rig()?;
        let root_id = rig
            .order
            .iter()
            .copied()
            .find(|&i| rig.nodes[i].joint)
            .context("Select a jointed rig")?;
        Ok(Self {
            name: "Montage".into(),
            fps: 60,
            root_id,
            root_mode: RootMode::Keep,
            loop_seconds: 0.,
            parts: vec![Part::full(p, p.clip_id.context("Choose a clip")?)?],
        })
    }
    fn layout(&self, p: &Project) -> Result<(Vec<Section>, Option<Attack>, Vec<f32>)> {
        ensure!(
            (1..=32).contains(&self.parts.len())
                && p.rig()?.nodes.get(self.root_id).is_some_and(|n| n.joint),
            "Select 1–32 clips and a valid root"
        );
        let mut sections: Vec<Section> = Vec::new();
        let mut windows = vec![];
        let mut events = vec![];
        let mut weapon: Option<Attack> = None;
        let mut times = vec![];
        let mut end = 0.;
        for (i, part) in self.parts.iter().enumerate() {
            let c = p.clip(part.clip_id)?;
            let lo = part.from_seconds;
            let hi = part.to_seconds;
            ensure!(
                lo >= 0.
                    && lo < hi
                    && hi <= c.duration
                    && (0.05..=8.).contains(&part.speed)
                    && part.travel_m.is_finite()
                    && part.travel_m.y == 0.
                    && part.travel_m.abs().max_element() <= 1000.,
                "Invalid range, horizontal travel or speed in section {}",
                i + 1
            );
            ensure!(
                !part.label.trim().is_empty() && part.label.chars().count() <= 96,
                "Use a short section name"
            );
            let blend = part.blend_seconds;
            ensure!(
                blend >= 0.
                    && if let Some(last) = sections.last() {
                        blend < last.end - last.start - last.blend_seconds
                    } else {
                        blend == 0.
                    },
                "Overlapping transitions or a blend on the first section"
            );
            let start = end - blend;
            let map = |t| part.map(start, t);
            end = map(hi);
            ensure!(
                end - start > blend && end - start >= 0.001,
                "Blend is longer than section {}",
                i + 1
            );
            times.extend([start, start + blend, end]);
            let mut window = |w: Option<[f32; 2]>| -> Result<Option<[f32; 2]>> {
                if let Some([a, b]) = w {
                    ensure!(
                        a >= lo && a < b && b <= hi,
                        "Windows must fit the source trim in section {}",
                        i + 1
                    );
                    let v = [map(a), map(b)];
                    times.extend(v);
                    Ok(Some(v))
                } else {
                    Ok(None)
                }
            };
            sections.push(Section {
                label: part.label.clone(),
                start,
                end,
                blend_seconds: blend,
                combo: window(part.combo)?,
                cancel: window(part.cancel)?,
            });
            if let Some(a) = p.content.attacks.get(&part.clip_id) {
                let first = weapon.get_or_insert_with(|| a.clone());
                ensure!(
                    first.prop_id == a.prop_id
                        && first.guard_m == a.guard_m
                        && first.tip_m == a.tip_m
                        && first.radius_m == a.radius_m
                        && first.targets == a.targets,
                    "Clips use incompatible combat geometry"
                );
                for [a, b] in a.windows() {
                    let interval = [map(a.max(lo)), map(b.min(hi))];
                    if interval[0] < interval[1] {
                        times.extend(interval);
                        windows.push(interval);
                    }
                }
                for e in &a.events {
                    if (lo..=hi).contains(&e.time_seconds) {
                        let time_seconds = map(e.time_seconds);
                        times.push(time_seconds);
                        events.push(Event {
                            name: e.name.clone(),
                            time_seconds,
                        });
                    }
                }
            }
        }
        ensure!(
            self.loop_seconds >= 0. && self.loop_seconds <= end * 0.5,
            "Loop blend exceeds half the montage"
        );
        times.extend([self.loop_seconds, end - self.loop_seconds]);
        windows.sort_by(|a, b| a[0].total_cmp(&b[0]));
        ensure!(
            windows.windows(2).all(|w| w[0][1] < w[1][0]),
            "Active hit windows overlap. Shorten the crossfade"
        );
        if let Some(a) = &mut weapon {
            a.markers_only = windows.is_empty();
            if a.markers_only {
                windows.push([0., end]);
            }
            events.sort_by(|a, b| a.time_seconds.total_cmp(&b.time_seconds));
            a.events = events;
            a.start = 0.;
            a.end = end;
            [a.active_start, a.active_end] = windows.remove(0);
            a.extra_windows = windows;
        }
        Ok((sections, weapon, times))
    }
}

fn smooth(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    t * t * (3. - 2. * t)
}
fn blend(a: &mut [LocalTransform], b: &[LocalTransform], w: f32) {
    for (v, &other) in a.iter_mut().zip(b) {
        *v = mix(*v, other, w);
    }
}
fn planar(v: Vec3) -> Vec3 {
    Vec3::new(v.x, 0., v.z)
}
fn yaw(q: Quat) -> f32 {
    let dir = q * Vec3::Z;
    dir.x.atan2(dir.z)
}
fn wrap(angle: f32) -> f32 {
    angle.sin().atan2(angle.cos())
}
#[derive(Default, Clone, Copy)]
struct Align {
    angle: f32,
    offset: Vec3,
}
impl Align {
    fn apply(self, v: &mut LocalTransform) {
        let q = Quat::from_rotation_y(self.angle);
        v.translation = (q * Vec3::from(v.translation) + self.offset).into();
        v.rotation = (q * Quat::from_array(v.rotation)).normalize().to_array();
    }
}
impl Plan {
    pub fn build(&self, p: &Project) -> Result<Project> {
        let (sections, weapon, landmarks) = self.layout(p)?;
        let duration = sections.last().unwrap().end;
        let times = grid(duration, self.fps, &landmarks)?;
        let root = self.root_id;
        let read = |i: usize, t: f32, align: Align| -> Result<Vec<LocalTransform>> {
            let part = &self.parts[i];
            let section = &sections[i];
            let u = ((t - section.start) / (section.end - section.start)).clamp(0., 1.);
            let time = (part.from_seconds + (part.to_seconds - part.from_seconds) * u)
                .clamp(part.from_seconds, part.to_seconds);
            let mut local = p.pose(Some(part.clip_id), time)?.local;
            local[root].translation =
                (Vec3::from(local[root].translation) + part.travel_m * smooth(u)).into();
            align.apply(&mut local[root]);
            Ok(local)
        };
        let mut offsets = vec![Align::default()];
        for (i, s) in sections.iter().enumerate().skip(1) {
            let a = read(i - 1, s.start, offsets[i - 1])?[root];
            let b = read(i, s.start, Align::default())?[root];
            let angle = yaw(Quat::from_array(a.rotation)) - yaw(Quat::from_array(b.rotation));
            offsets.push(Align {
                angle,
                offset: planar(
                    Vec3::from(a.translation)
                        - Quat::from_rotation_y(angle) * Vec3::from(b.translation),
                ),
            });
        }
        let first = read(0, 0., offsets[0])?;
        let start = Vec3::from(first[root].translation);
        let mut last_yaw = yaw(Quat::from_array(first[root].rotation));
        let mut turn = 0.;
        let mut trajectory = vec![];
        let mut output = render(p, &self.name, &times, |t| {
            let i = sections.partition_point(|s| s.start <= t).saturating_sub(1);
            let mut current = read(i, t, offsets[i])?;
            let s = &sections[i];
            if i > 0 && s.blend_seconds > 0. && t < s.start + s.blend_seconds {
                let prev = read(i - 1, t, offsets[i - 1])?;
                blend(
                    &mut current,
                    &prev,
                    1. - smooth((t - s.start) / s.blend_seconds),
                );
            }
            let v = &mut current[root];
            let pos = Vec3::from(v.translation);
            let q = Quat::from_array(v.rotation);
            let heading = yaw(q);
            turn += wrap(heading - last_yaw);
            last_yaw = heading;
            let translation_m = planar(pos - start);
            if self.root_mode != RootMode::Keep {
                v.translation = (pos - translation_m).into();
            }
            if self.root_mode == RootMode::Extract {
                v.rotation = (Quat::from_rotation_y(-turn) * q).normalize().to_array();
            }
            if self.loop_seconds > 0. {
                let w = 1. - smooth(t.min(duration - t) / self.loop_seconds);
                blend(&mut current, &first, w);
            }
            let v = current[root];
            let (delta, angle) = match self.root_mode {
                RootMode::Keep => (
                    planar(Vec3::from(v.translation) - start),
                    wrap(
                        yaw(Quat::from_array(v.rotation))
                            - yaw(Quat::from_array(first[root].rotation)),
                    ),
                ),
                RootMode::InPlace => (translation_m, 0.),
                RootMode::Extract => (translation_m, turn),
            };
            trajectory.push(RootKey {
                time_seconds: t,
                translation_m: delta,
                yaw_deg: angle.to_degrees(),
            });
            Ok(current)
        })?;
        if let Some(a) = weapon {
            output.content.attacks.insert(0, a);
        }
        output.content.sequences.insert(
            0,
            Sequence {
                plan: self.clone(),
                sections,
                trajectory,
            },
        );
        output.content.validate(output.rig()?)?;
        Ok(output)
    }
}

#[derive(Serialize)]
pub struct Decision {
    pub accepted: bool,
    buffered: bool,
    execute_seconds: Option<f32>,
    next_section: Option<usize>,
}
impl Sequence {
    pub fn evaluate(
        &self,
        index: usize,
        kind: &str,
        time: f32,
        buffer_ms: f32,
    ) -> Result<Decision> {
        let s = self.sections.get(index).context("Unknown section")?;
        ensure!(
            time >= 0.
                && time <= self.sections.last().context("Missing section")?.end
                && (0.0..=500.).contains(&buffer_ms),
            "Invalid time or buffer"
        );
        let combo = kind == "combo";
        ensure!(combo || kind == "cancel", "Use combo or cancel");
        let next_section = (combo && index + 1 < self.sections.len()).then_some(index + 1);
        let gate = if combo { s.combo } else { s.cancel };
        let execute_seconds = gate.and_then(|[a, b]| {
            let early = if combo { buffer_ms * 0.001 } else { 0. };
            (time >= s.start
                && time + early + 1e-6 >= a
                && time <= b + 1e-6
                && (!combo || next_section.is_some()))
            .then_some(time.max(a))
        });
        Ok(Decision {
            accepted: execute_seconds.is_some(),
            buffered: execute_seconds.is_some_and(|t| t > time),
            execute_seconds,
            next_section: next_section.filter(|_| execute_seconds.is_some()),
        })
    }
}
pub fn measure(p: &Project, node: usize, fps: u32) -> Result<Vec<RootKey>> {
    ensure!(
        p.rig()?.nodes.get(node).is_some_and(|n| n.joint),
        "Choose a root joint"
    );
    let mut out = vec![];
    let mut start = Vec3::ZERO;
    let mut last = 0.;
    let mut turn = 0.;
    for time_seconds in grid(p.duration(), fps, &[])? {
        let local = p.pose(p.clip_id, time_seconds)?.local[node];
        let pos = Vec3::from(local.translation);
        let heading = yaw(Quat::from_array(local.rotation));
        if out.is_empty() {
            last = heading;
            start = pos;
        }
        turn += wrap(heading - last);
        last = heading;
        out.push(RootKey {
            time_seconds,
            translation_m: planar(pos - start),
            yaw_deg: turn.to_degrees(),
        });
    }
    Ok(out)
}
pub fn seam(p: &Project) -> Result<(f32, f32)> {
    let first = p.pose(p.clip_id, 0.)?;
    let last = p.pose(p.clip_id, p.duration())?;
    let mut distance = 0_f32;
    let mut degrees = 0_f32;
    for (id, n) in p.rig()?.nodes.iter().enumerate() {
        if n.joint {
            distance = distance.max(first.world[id].w_axis.distance(last.world[id].w_axis));
            let r = Quat::from_array(first.local[id].rotation).inverse()
                * Quat::from_array(last.local[id].rotation);
            degrees = degrees.max(2. * r.xyz().length().atan2(r.w.abs()).to_degrees());
        }
    }
    Ok((distance, degrees))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn montage_crossfades_two_distinct_clips_and_can_trim_out_hits() {
        let mut p = Project::default();
        crate::avatar::create_avatar(&mut p, false).unwrap();
        let root = Plan::initial(&p).unwrap().root_id;
        let mut a = Attack::preset(&p);
        a.events[0].time_seconds = 0.1;
        p.set_attack(p.revision, Some(a)).unwrap();
        let mut trim = Plan::initial(&p).unwrap();
        trim.parts[0].to_seconds = 0.2;
        let pre = trim.build(&p).unwrap();
        assert!(pre.attack().unwrap().markers_only);
        assert_eq!(pre.attack().unwrap().events.len(), 1);
        let mut plan = Plan::initial(&p).unwrap();
        p.create_clip(p.revision, "High".into(), 1.).unwrap();
        let rig = p.rig().unwrap();
        let raised = render(&p, "Raised", &[0., 1.], |_| {
            let mut v = rig.nodes.iter().map(|n| n.rest).collect::<Vec<_>>();
            v[root].translation[1] += 1.;
            Ok(v)
        })
        .unwrap();
        p.content.clips[1] = raised.content.clips[0].clone();
        let mut b = Part::full(&p, 1).unwrap();
        b.blend_seconds = 0.4;
        plan.parts.push(b);
        let result = plan.build(&p).unwrap();
        let y = |t| result.pose(Some(0), t).unwrap().local[root].translation[1];
        assert!((y(0.8) - y(0.) - 0.5).abs() < 0.0001);
        assert!((y(1.1) - y(0.) - 1.).abs() < 0.0001);
    }
}
