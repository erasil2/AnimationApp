//! Presentation clock is independent from the clip and gameplay events.
use crate::core::Project;
use anyhow::{Context, Result, ensure};
use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CameraKey {
    pub time_seconds: f32,
    pub center_m: Vec3,
    pub height_m: f32,
    pub yaw_deg: f32,
    pub pitch_deg: f32,
    pub roll_deg: f32,
    pub cut: bool,
}
impl CameraKey {
    pub fn orientation(self) -> Quat {
        Quat::from_rotation_z(self.roll_deg.to_radians())
            * Quat::from_rotation_x(self.pitch_deg.to_radians())
            * Quat::from_rotation_y(self.yaw_deg.to_radians())
    }
}
#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Accent {
    pub time_seconds: f32,
    pub before_seconds: f32,
    pub after_seconds: f32,
    pub speed: f32,
    pub freeze_seconds: f32,
    pub shake_m: f32,
    pub shake_seconds: f32,
}
impl Accent {
    pub fn new(t: f32) -> Self {
        Self {
            time_seconds: t,
            before_seconds: 0.10,
            after_seconds: 0.07,
            speed: 0.45,
            freeze_seconds: 0.08,
            shake_m: 0.022,
            shake_seconds: 0.16,
        }
    }
}
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reel {
    pub keys: Vec<CameraKey>,
    pub accents: Vec<Accent>,
    pub trail_seconds: f32,
}
#[derive(Serialize)]
pub struct Shot {
    pub display_seconds: f32,
    pub source_seconds: f32,
    pub camera: CameraKey,
    pub frozen: bool,
    pub speed: f32,
    pub shake_m: Vec3,
    pub cut_index: usize,
}
impl Reel {
    pub fn preset(p: &Project) -> Result<Self> {
        let d = p.duration();
        ensure!(d > 0., "Choose a non-empty clip");
        let pose = p.pose(p.clip_id, 0.)?;
        let mut lo = Vec3::splat(f32::INFINITY);
        let mut hi = -lo;
        for (i, n) in p.rig()?.nodes.iter().enumerate() {
            if n.joint {
                let v = pose.world[i].w_axis.truncate();
                lo = lo.min(v);
                hi = hi.max(v);
            }
        }
        ensure!(lo.is_finite(), "No joints");
        let center = (lo + hi) * 0.5;
        let height = (hi - lo).max_element().max(0.01) * 1.8;
        let key = CameraKey {
            time_seconds: 0.,
            center_m: center,
            height_m: height,
            yaw_deg: 40.,
            pitch_deg: -14.,
            roll_deg: 0.,
            cut: false,
        };
        let mut reel = Self {
            keys: vec![key],
            accents: vec![],
            trail_seconds: if p.attack().and_then(|a| a.prop_id).is_some() {
                0.115
            } else {
                0.
            },
        };
        if let Some(a) = p.attack() {
            for e in a
                .events
                .iter()
                .filter(|e| e.name.eq_ignore_ascii_case("impact"))
                .take(32)
            {
                let t = e.time_seconds;
                if t < 0.12
                    || t > d - 0.1
                    || reel
                        .accents
                        .last()
                        .is_some_and(|v| v.time_seconds + 0.35 > t)
                {
                    continue;
                }
                let yaw = if reel.accents.len().is_multiple_of(2) {
                    26.
                } else {
                    -34.
                };
                reel.accents.push(Accent::new(t));
                reel.keys.push(CameraKey {
                    time_seconds: t - 0.115,
                    cut: true,
                    height_m: height * 0.93,
                    yaw_deg: yaw + 7.,
                    ..key
                });
                reel.keys.push(CameraKey {
                    time_seconds: t,
                    center_m: center + Vec3::Y * height * 0.04,
                    height_m: height * 0.88,
                    yaw_deg: yaw,
                    roll_deg: -3.,
                    ..key
                });
            }
        }
        reel.keys.push(CameraKey {
            time_seconds: d,
            yaw_deg: 14.,
            ..key
        });
        // Frame the moving blade as well as the rig, including the pre-impact trail.
        let mut points = vec![];
        let mut times: Vec<_> = (0..=18).map(|i| d * (i as f32 / 18.)).collect();
        for e in &reel.accents {
            times.extend([
                e.time_seconds - e.before_seconds,
                e.time_seconds,
                e.time_seconds + e.after_seconds,
            ]);
        }
        for t in times {
            let pose = p.pose(p.clip_id, t)?;
            for (i, _) in p.rig()?.nodes.iter().enumerate().filter(|(_, n)| n.joint) {
                points.push(pose.world[i].w_axis.truncate());
            }
            if let Some(a) = p.attack().filter(|a| a.prop_id.is_some()) {
                points.extend(a.blade(p, &pose)?);
            }
        }
        for &v in &points {
            lo = lo.min(v);
            hi = hi.max(v);
        }
        let focus = (lo + hi) * 0.5;
        let extent = points
            .iter()
            .map(|v| v.distance(focus))
            .fold(0_f32, f32::max);
        for k in &mut reel.keys {
            k.center_m = focus;
            k.height_m = k
                .height_m
                .max(2.38 * extent * (k.height_m / height).max(0.96));
        }
        Ok(reel)
    }
    pub fn validate(&self, d: f32) -> Result<()> {
        ensure!(
            d > 0.
                && (1..=256).contains(&self.keys.len())
                && self.accents.len() <= 64
                && (0.0..=0.75).contains(&self.trail_seconds),
            "Invalid clip, key count or trail"
        );
        let mut last = -1.;
        for k in &self.keys {
            ensure!(
                k.time_seconds > last
                    && (0.0..=d).contains(&k.time_seconds)
                    && (0.001..=100000.).contains(&k.height_m)
                    && k.center_m.is_finite()
                    && k.center_m.abs().max_element() <= 1e6
                    && [k.yaw_deg, k.pitch_deg, k.roll_deg]
                        .into_iter()
                        .all(|v| v.abs() <= 3600.),
                "Camera keys must be distinct and sorted, with a positive height"
            );
            last = k.time_seconds;
        }
        last = -1.;
        let mut end = 0.;
        for a in &self.accents {
            ensure!(
                a.time_seconds > last
                    && a.before_seconds >= 0.
                    && a.after_seconds >= 0.
                    && a.time_seconds - a.before_seconds >= end - 1e-6
                    && a.time_seconds + a.after_seconds <= d + 1e-6
                    && (0.0..=d).contains(&a.time_seconds)
                    && (0.05..=1.).contains(&a.speed)
                    && (0.0..=3.).contains(&a.freeze_seconds)
                    && (0.0..=1.).contains(&a.shake_m)
                    && (0.0..=3.).contains(&a.shake_seconds),
                "Use sorted, non-overlapping effect ranges inside the clip"
            );
            last = a.time_seconds;
            end = a.time_seconds + a.after_seconds;
        }
        Ok(())
    }
    pub fn duration(&self, d: f32) -> f32 {
        d + self
            .accents
            .iter()
            .map(|v| v.freeze_seconds + (v.before_seconds + v.after_seconds) * (1. / v.speed - 1.))
            .sum::<f32>()
    }
    pub fn display_at(&self, source: f32) -> f32 {
        let mut t = source;
        for a in &self.accents {
            t += (source - a.time_seconds + a.before_seconds)
                .clamp(0., a.before_seconds + a.after_seconds)
                * (1. / a.speed - 1.);
            if source > a.time_seconds {
                t += a.freeze_seconds;
            }
        }
        t
    }
    pub fn sample(&self, d: f32, t: f32) -> Shot {
        let mut extra = 0.;
        let mut source = t;
        let mut speed = 1.;
        let mut shake = Vec3::ZERO;
        for a in &self.accents {
            let at = a.time_seconds;
            let start = at - a.before_seconds + extra;
            let hit = start + a.before_seconds / a.speed;
            let release = hit + a.freeze_seconds;
            let stop = release + a.after_seconds / a.speed;
            let u = t - hit;
            if u >= 0. && u < a.shake_seconds {
                let w = a.shake_m * (1. - u / a.shake_seconds).powi(2);
                shake += Vec3::new((u * 143.).cos(), (u * 191.).sin(), 0.) * w;
            }
            if t < start {
                break;
            }
            if t < hit {
                speed = a.speed;
                source = at - (hit - t) * speed;
                break;
            }
            if t < release {
                speed = 0.;
                source = at;
                break;
            }
            if t < stop {
                speed = a.speed;
                source = at + (t - release) * speed;
                break;
            }
            extra = stop - at - a.after_seconds;
            source = t - extra;
        }
        source = source.clamp(0., d);
        let i = self
            .keys
            .partition_point(|k| k.time_seconds <= source + 1e-6)
            .saturating_sub(1);
        let mut camera = self.keys[i];
        if let Some(b) = self.keys.get(i + 1).filter(|b| !b.cut) {
            let f = ((source - camera.time_seconds) / (b.time_seconds - camera.time_seconds))
                .clamp(0., 1.);
            let w = f * f * (3. - 2. * f);
            let turn = |a: f32, b: f32| a + ((b - a + 180.).rem_euclid(360.) - 180.) * w;
            camera.center_m = camera.center_m.lerp(b.center_m, w);
            camera.height_m += (b.height_m - camera.height_m) * w;
            camera.yaw_deg = turn(camera.yaw_deg, b.yaw_deg);
            camera.pitch_deg = turn(camera.pitch_deg, b.pitch_deg);
            camera.roll_deg = turn(camera.roll_deg, b.roll_deg);
        }
        camera.time_seconds = source;
        camera.center_m += camera.orientation().inverse() * shake;
        Shot {
            display_seconds: t,
            source_seconds: source,
            camera,
            frozen: speed == 0.,
            speed,
            shake_m: shake,
            cut_index: self.keys[..=i].iter().filter(|k| k.cut).count(),
        }
    }
}
impl Project {
    pub fn reel(&self) -> Option<&Reel> {
        self.clip_id.and_then(|i| self.content.reels.get(&i))
    }
    pub fn set_reel(&mut self, rev: u64, reel: Option<Reel>) -> Result<()> {
        self.check_revision(rev)?;
        ensure!(
            !self.has_window_preview() && !self.has_pose_overrides(),
            "Finish temporary pose first"
        );
        let id = self.clip_id.context("Select a clip")?;
        let mut next = self.content.clone();
        if let Some(s) = reel {
            s.validate(self.duration())?;
            next.reels.insert(id, s);
        } else {
            ensure!(next.reels.remove(&id).is_some(), "No saved camera");
        }
        self.commit(next);
        Ok(())
    }
}
