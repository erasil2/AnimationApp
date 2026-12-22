//! Sample a solved driver once. Turn the filtered residual into ordinary,
//! bounded additive curves. Playback and random seeks need no simulation.
use crate::core::{Pose, Project};
use crate::graph::{Channel, Curve, Key, Mode};
use anyhow::{Result, ensure};
use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::f32::consts::TAU;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub driver_id: usize,
    pub node_ids: Vec<usize>,
    pub channel: Channel,
    pub axes: Vec3,
    pub from_seconds: f32,
    pub to_seconds: f32,
    pub fps: u32,
    pub delay_ms: f32,
    pub stagger_ms: f32,
    pub frequency_hz: f32,
    pub damping: f32,
    pub inertia: f32,
    pub falloff: f32,
    pub limit: f32,
    pub release_seconds: f32,
    pub follow_through: f32,
    pub fade_ms: f32,
}

impl Settings {
    pub fn preset(driver: usize, duration: f32) -> Self {
        Self {
            driver_id: driver,
            node_ids: vec![driver],
            channel: Channel::Rotation,
            axes: Vec3::ONE,
            from_seconds: 0.,
            to_seconds: duration,
            fps: 60,
            delay_ms: 16.,
            stagger_ms: 32.,
            frequency_hz: 5.,
            damping: 0.72,
            inertia: 0.22,
            falloff: 0.85,
            limit: 12.,
            release_seconds: duration * 0.54,
            follow_through: 0.55,
            fade_ms: 90_f32.min(duration * 200.),
        }
    }
    fn validate(&self, p: &Project) -> Result<usize> {
        let rig = p.rig()?;
        let valid = |id| {
            rig.nodes
                .get(id)
                .is_some_and(|n: &crate::core::Node| n.joint)
        };
        ensure!(
            p.clip_id.is_some() && valid(self.driver_id),
            "Choose a clip and driver joint"
        );
        ensure!(
            (1..=32).contains(&self.node_ids.len())
                && self.node_ids.iter().copied().all(valid)
                && self.node_ids.iter().collect::<BTreeSet<_>>().len() == self.node_ids.len(),
            "Use 1–32 distinct joint IDs"
        );
        ensure!(
            self.axes.is_finite()
                && self.axes.abs().max_element() <= 1.
                && self.axes.length_squared() > 0.,
            "Axis gains must be in [-1,1] with at least one active axis"
        );
        let cap = match self.channel {
            Channel::Rotation => 180.,
            Channel::IkTarget => {
                ensure!(
                    self.node_ids.iter().all(|id| p
                        .content
                        .chains
                        .iter()
                        .any(|c| c.enabled && c.tip_id == *id)),
                    "Every target must be an enabled IK tip"
                );
                10.
            }
            _ => anyhow::bail!("Use rotation or ik_target"),
        };
        ensure!(
            self.limit > 0. && self.limit <= cap,
            "Invalid amplitude limit"
        );
        let duration = self.to_seconds - self.from_seconds;
        ensure!(
            self.from_seconds >= 0.
                && self.to_seconds <= p.duration()
                && duration > 0.
                && self.release_seconds >= self.from_seconds
                && self.release_seconds <= self.to_seconds,
            "Release and interval must be inside the clip"
        );
        ensure!(
            (1..=240).contains(&self.fps)
                && (0.2..=30.).contains(&self.frequency_hz)
                && self.frequency_hz * 2. < self.fps as f32,
            "Sample above twice the spring frequency"
        );
        ensure!(
            (0.0..=2.).contains(&self.inertia)
                && (0.0..=2.).contains(&self.damping)
                && (0.0..=2.).contains(&self.follow_through)
                && (0.0..=1.).contains(&self.falloff),
            "Invalid spring gain or damping"
        );
        let lag = self.delay_ms + (self.node_ids.len() - 1) as f32 * self.stagger_ms;
        ensure!(
            self.delay_ms >= 0.
                && self.stagger_ms >= 0.
                && lag < duration * 1000.
                && self.fade_ms > 0.
                && self.fade_ms <= duration * 500.,
            "Delay must fit the range, fade must fit half the range"
        );
        let n = (duration * self.fps as f32).round() as usize;
        ensure!(
            (3..=2000).contains(&n) && (n + 1) * self.node_ids.len() <= 24000,
            "Use 4–2001 samples and at most 24000 joint samples"
        );
        ensure!(
            !p.stack()
                .is_some_and(|s| s.layers.iter().any(|l| l.solo && !l.muted)),
            "Disable solo before generating motion"
        );
        Ok(n)
    }
}

#[derive(Serialize)]
pub struct Response {
    pub node_id: usize,
    pub delay_ms: f32,
    pub peak: f32,
    pub peak_seconds: f32,
    pub limited_samples: usize,
    pub offsets: Vec<Vec3>,
}
#[derive(Serialize)]
pub struct Motion {
    pub settings: Settings,
    pub times_seconds: Vec<f32>,
    pub responses: Vec<Response>,
    pub revision: u64,
    pub source: u64,
    pub clip_id: usize,
}

// Solve x'' + 2ζωx' + ω²x = 0 about a fixed equilibrium, including
// critical and overdamped cases. This also advances a free release impulse.
fn decay(x: Vec3, v: Vec3, w: f32, z: f32, t: f32) -> (Vec3, Vec3) {
    let a = z * w;
    let b = w * (1. - z * z).abs().sqrt();
    let (c, s) = if b < 1e-5 {
        let e = (-a * t).exp();
        (e, t * e)
    } else if z < 1. {
        let e = (-a * t).exp();
        (e * (b * t).cos(), e * (b * t).sin() / b)
    } else {
        let l = ((-a + b) * t).exp();
        let r = ((-a - b) * t).exp();
        ((l + r) * 0.5, (l - r) / (2. * b))
    };
    (x * c + (v + x * a) * s, v * c - (x * (w * w) + v * a) * s)
}
fn sample(signal: &[Vec3], index: f32) -> Vec3 {
    let x = index.clamp(0., (signal.len() - 1) as f32);
    let i = x as usize;
    signal[i].lerp(signal[(i + 1).min(signal.len() - 1)], x - i as f32)
}
fn response(s: &Settings, signal: &[Vec3], times: &[f32], index: usize) -> Response {
    let delay_ms = s.delay_ms + index as f32 * s.stagger_ms;
    let mut r = Response {
        node_id: s.node_ids[index],
        delay_ms,
        peak: 0.,
        peak_seconds: times[0],
        limited_samples: 0,
        offsets: Vec::with_capacity(times.len()),
    };
    let step = (s.to_seconds - s.from_seconds) / (times.len() - 1) as f32;
    let lag = delay_ms * 0.001 / step;
    let w = TAU * s.frequency_hz;
    let mut x = signal[0];
    let mut v = Vec3::ZERO;
    let release = (s.release_seconds - s.from_seconds) / step;
    let width = release.min((0.05 / step).max(1.));
    let kick = (sample(signal, release) - sample(signal, release - width))
        / (width.max(0.001) * step)
        * s.follow_through;
    for (i, &t) in times.iter().enumerate() {
        if i > 0 {
            // Drive with a linear ramp between samples. Subtract its particular
            // solution to integrate the homogeneous oscillator without Euler drift.
            let a = sample(signal, (i - 1) as f32 - lag);
            let b = sample(signal, i as f32 - lag);
            let u = (b - a) / step;
            let bias = u * (2. * s.damping / w);
            let (dx, dv) = decay(x - a + bias, v - u, w, s.damping, step);
            x = dx + b - bias;
            v = dv + u;
        }
        let elapsed = t - s.release_seconds - delay_ms * 0.001;
        let carry = if elapsed > 0. {
            decay(Vec3::ZERO, kick, w, s.damping, elapsed).0
        } else {
            Vec3::ZERO
        };
        let fade = ((t - s.from_seconds).min(s.to_seconds - t) * 1000. / s.fade_ms).clamp(0., 1.);
        let envelope = fade * fade * (3. - 2. * fade);
        let raw = ((x - signal[i]) * s.inertia + carry) * s.axes * s.falloff.powi(index as i32);
        if raw.length() > s.limit && envelope > 0. {
            r.limited_samples += 1;
        }
        let offset = raw.clamp_length_max(s.limit) * envelope;
        if offset.length() > r.peak {
            r.peak = offset.length();
            r.peak_seconds = t;
        }
        r.offsets.push(offset);
    }
    r
}
fn orientation(pose: &Pose, path: &[usize]) -> Quat {
    path.iter()
        .rev()
        .fold(Quat::IDENTITY, |q, &i| {
            q * Quat::from_array(pose.local[i].rotation).normalize()
        })
        .normalize()
}

impl Project {
    pub fn secondary_motion(&self, s: Settings) -> Result<Motion> {
        let n = s.validate(self)?;
        let rig = self.rig()?;
        let mut path = vec![s.driver_id];
        while let Some(id) = rig.nodes[*path.last().unwrap()].parent {
            path.push(id);
        }
        let mut times_seconds = Vec::with_capacity(n + 1);
        let mut signal = Vec::with_capacity(n + 1);
        let mut previous = None;
        let mut angle = Vec3::ZERO;
        for i in 0..=n {
            let t = if i == n {
                s.to_seconds
            } else {
                s.from_seconds + (s.to_seconds - s.from_seconds) * (i as f32 / n as f32)
            };
            let pose = self.pose(self.clip_id, t)?;
            let value = if s.channel == Channel::Rotation {
                let q = orientation(&pose, &path);
                if let Some(prev) = previous {
                    angle += relative_degrees(prev, q);
                }
                previous = Some(q);
                angle
            } else {
                pose.world[s.driver_id].w_axis.truncate()
            };
            ensure!(value.is_finite(), "Non-finite driver motion");
            times_seconds.push(t);
            signal.push(value);
        }
        let responses: Vec<_> = (0..s.node_ids.len())
            .map(|i| response(&s, &signal, &times_seconds, i))
            .collect();
        ensure!(
            responses
                .iter()
                .flat_map(|r| &r.offsets)
                .all(|v| v.is_finite()),
            "Invalid secondary motion"
        );
        Ok(Motion {
            settings: s,
            times_seconds,
            responses,
            revision: self.revision,
            source: self.source,
            clip_id: self.clip_id.unwrap(),
        })
    }
    pub fn add_secondary(&mut self, motion: &Motion, name: String) -> Result<u64> {
        self.check_revision(motion.revision)?;
        ensure!(
            self.source == motion.source && self.clip_id == Some(motion.clip_id),
            "Clip changed, preview again"
        );
        ensure!(
            motion.responses.iter().any(|r| r.peak > 1e-6),
            "No movement. Change the driver, axes or timing."
        );
        let mut curves = Vec::new();
        for row in &motion.responses {
            for axis in 0..3 {
                if motion.settings.axes[axis] == 0. {
                    continue;
                }
                let keys = motion
                    .times_seconds
                    .iter()
                    .zip(&row.offsets)
                    .map(|(&time_seconds, value)| Key {
                        time_seconds,
                        value: value[axis],
                        mode: Mode::Linear,
                        handles: None,
                    })
                    .collect();
                curves.push(Curve {
                    node_id: row.node_id,
                    channel: motion.settings.channel,
                    axis,
                    bounded: true,
                    keys,
                });
            }
        }
        self.insert_motion_layer(
            motion.revision,
            name,
            motion.settings.node_ids.clone(),
            curves,
        )
    }
}
fn relative_degrees(a: Quat, b: Quat) -> Vec3 {
    let q = (a.inverse() * b).normalize();
    let q = if q.w < 0. { -q } else { q };
    q.to_scaled_axis() * 180. / std::f32::consts::PI
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dynamics_rotation_wrap_and_damping() {
        let q = Quat::from_rotation_z(179f32.to_radians());
        let b = Quat::from_rotation_z(-179f32.to_radians());
        assert!((relative_degrees(q, b).z - 2.).abs() < 0.001);
        assert_eq!(relative_degrees(q, b), relative_degrees(q, -b));
        for z in [0.3, 1., 1.8] {
            assert!(decay(Vec3::X, Vec3::Y, 20., z, 2.).0.length() < 0.001);
        }
        let times: Vec<_> = (0..=120).map(|i| i as f32 / 120.).collect();
        let path: Vec<_> = times.iter().map(|t| Vec3::X * t.min(0.4) * 20.).collect();
        let mut s = Settings::preset(0, 1.);
        s.node_ids.push(1);
        s.delay_ms = 0.;
        s.inertia = 0.;
        s.release_seconds = 0.4;
        s.stagger_ms = 100.;
        s.falloff = 0.5;
        let r = response(&s, &path, &times, 0);
        let delayed = response(&s, &path, &times, 1);
        assert!(r.peak > 0. && (delayed.peak_seconds - r.peak_seconds - 0.1).abs() < 0.001);
        assert!((delayed.peak - r.peak * 0.5).abs() < 0.001);
        assert_eq!(r.offsets[0], Vec3::ZERO);
        assert_eq!(r.offsets[120], Vec3::ZERO);
        s.follow_through = 0.;
        s.inertia = 1.;
        s.limit = 0.02;
        let r = response(&s, &path, &times, 0);
        assert!(r.limited_samples > 0 && r.peak <= 0.02001);
        assert_eq!(response(&s, &[Vec3::ZERO; 121], &times, 0).peak, 0.);
    }
}
