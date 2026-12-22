use std::{collections::BTreeMap, sync::Arc};

use anyhow::{Context, Result, ensure};
use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};

use crate::core::{Clip, Pose, Project, Rig};

pub const MAX_SAMPLES: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Space {
    World,
    Root { node_id: usize },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub name: String,
    pub node_id: usize,
    pub clip_id: usize,
    pub local_offset: Vec3,
    pub space: Space,
    pub start_seconds: f32,
    pub end_seconds: f32,
    pub frames_per_second: f32,
    pub samples_per_frame: u32,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Tracer {
    pub id: u64,
    pub settings: Settings,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Sample {
    pub time_seconds: f32,
    pub frame: f64,
    pub position: Vec3,
    pub orientation_xyzw: [f32; 4],
    pub linear_meters_per_second: Option<f64>,
    pub angular_degrees_per_second: Option<f64>,
}

pub struct Series {
    pub samples: Vec<Sample>,
}

#[derive(Default)]
pub struct Cache {
    revision: Option<u64>,
    entries: BTreeMap<u64, Arc<Series>>,
}

impl Settings {
    pub fn validate(&self, rig: &Rig, clips: &[Arc<Clip>]) -> Result<()> {
        ensure!(!self.name.trim().is_empty(), "Enter a tracer name");
        ensure!(
            rig.nodes.get(self.node_id).is_some_and(|node| node.joint),
            "Tracer must be attached to an existing joint"
        );
        ensure!(
            self.local_offset.is_finite(),
            "Tracer offset must be finite"
        );
        let clip = clips
            .get(self.clip_id)
            .with_context(|| format!("Unknown clip {}", self.clip_id))?;
        ensure!(
            self.start_seconds.is_finite()
                && self.end_seconds.is_finite()
                && 0.0 <= self.start_seconds
                && self.start_seconds <= self.end_seconds
                && self.end_seconds <= clip.duration,
            "Tracer range must lie inside the clip (0 to {} seconds)",
            clip.duration
        );
        ensure!(
            (1.0..=240.0).contains(&self.frames_per_second),
            "Tracer FPS must be between 1 and 240"
        );
        ensure!(
            (1..=16).contains(&self.samples_per_frame),
            "Tracer samples per frame must be between 1 and 16"
        );
        ensure!(
            self.intervals() < MAX_SAMPLES as f64,
            "Tracer range exceeds {MAX_SAMPLES} samples; shorten the range or lower the sample rate"
        );
        self.orientation_path(rig)?;
        Ok(())
    }

    pub fn sample_rate_hz(&self) -> f64 {
        f64::from(self.frames_per_second) * f64::from(self.samples_per_frame)
    }

    fn intervals(&self) -> f64 {
        let span = f64::from(self.end_seconds) - f64::from(self.start_seconds);
        (span * self.sample_rate_hz()).ceil()
    }

    fn orientation_path(&self, rig: &Rig) -> Result<Vec<usize>> {
        let stop = match self.space {
            Space::World => None,
            Space::Root { node_id } => Some(node_id),
        };
        let mut path = Vec::new();
        let mut current = Some(self.node_id);
        while current != stop {
            let node_id = current
                .context("Reference root must be the joint itself or one of its ancestors")?;
            let node = rig
                .nodes
                .get(node_id)
                .context("Unknown tracer joint or reference root")?;
            path.push(node_id);
            current = node.parent;
        }
        path.reverse();
        Ok(path)
    }

    fn position(&self, pose: &Pose) -> Result<Vec3> {
        let transform = pose.world[self.node_id];
        let position = match self.space {
            Space::World => transform.transform_point3(self.local_offset),
            Space::Root { node_id } if node_id == self.node_id => self.local_offset,
            Space::Root { node_id } => {
                let inverse = pose.world[node_id].inverse();
                ensure!(
                    inverse.is_finite(),
                    "Tracer reference root has a singular transform"
                );
                (inverse * transform).transform_point3(self.local_offset)
            }
        };
        ensure!(
            position.is_finite(),
            "Tracer point exceeds the coordinate range"
        );
        Ok(position)
    }
}

impl Project {
    pub fn trace_settings(&self, id: u64) -> Result<&Settings> {
        self.content
            .tracers
            .iter()
            .find(|tracer| tracer.id == id)
            .map(|tracer| &tracer.settings)
            .with_context(|| format!("Unknown tracer {id}"))
    }

    pub fn trace_series(&self, id: u64) -> Result<Arc<Series>> {
        let settings = self.trace_settings(id)?;
        {
            let mut cache = self.trace_cache.lock().unwrap();
            if cache.revision != Some(self.revision) {
                cache.entries.clear();
                cache.revision = Some(self.revision);
            }
            if let Some(series) = cache.entries.get(&id) {
                return Ok(Arc::clone(series));
            }
        }
        let series = Arc::new(sample_motion(self, settings)?);
        self.trace_cache
            .lock()
            .unwrap()
            .entries
            .insert(id, Arc::clone(&series));
        Ok(series)
    }
}

fn sample_motion(project: &Project, settings: &Settings) -> Result<Series> {
    let rig = project.rig()?;
    settings.validate(rig, &project.content.clips)?;
    let path = settings.orientation_path(rig)?;
    let intervals = settings.intervals() as usize;
    let start = f64::from(settings.start_seconds);
    let step = 1.0 / settings.sample_rate_hz();
    let mut samples: Vec<Sample> = Vec::with_capacity(intervals + 1);
    for index in 0..=intervals {
        let time = if index == intervals {
            settings.end_seconds
        } else {
            (start + index as f64 * step) as f32
        };
        if samples
            .last()
            .is_some_and(|sample| sample.time_seconds >= time)
        {
            continue;
        }
        let pose = project
            .pose(Some(settings.clip_id), time)
            .with_context(|| format!("Cannot calculate tracer pose at {time:.6} s"))?;
        let orientation = path.iter().fold(Quat::IDENTITY, |rotation, &node| {
            (rotation * Quat::from_array(pose.local[node].rotation).normalize()).normalize()
        });
        ensure!(
            orientation.is_finite(),
            "Invalid tracer rotation at {time:.6} s"
        );
        samples.push(Sample {
            time_seconds: time,
            frame: f64::from(time) * f64::from(settings.frames_per_second),
            position: settings
                .position(&pose)
                .with_context(|| format!("At {time:.6} s"))?,
            orientation_xyzw: orientation.to_array(),
            linear_meters_per_second: None,
            angular_degrees_per_second: None,
        });
    }
    let intervals: Vec<_> = samples
        .windows(2)
        .map(|pair| {
            let a = pair[0];
            let b = pair[1];
            let relative = Quat::from_array(a.orientation_xyzw).conjugate()
                * Quat::from_array(b.orientation_xyzw);
            let [x, y, z, w] = relative.to_array().map(f64::from);
            let angle = 2.0 * (x * x + y * y + z * z).sqrt().atan2(w.abs());
            let distance = a.position.as_dvec3().distance(b.position.as_dvec3());
            let dt = f64::from(b.time_seconds) - f64::from(a.time_seconds);
            (distance, angle.to_degrees(), dt)
        })
        .collect();
    for (index, sample) in samples.iter_mut().enumerate() {
        // Use adjacent interval lengths, so a change of direction does not cancel speed.
        let mut sum = (0.0, 0.0, 0.0);
        for (distance, angle, time) in index
            .checked_sub(1)
            .and_then(|i| intervals.get(i))
            .into_iter()
            .chain(intervals.get(index))
        {
            sum.0 += distance;
            sum.1 += angle;
            sum.2 += time;
        }
        if sum.2 > 0.0 {
            sample.linear_meters_per_second = Some(sum.0 / sum.2);
            sample.angular_degrees_per_second = Some(sum.1 / sum.2);
        }
    }
    Ok(Series { samples })
}

#[cfg(feature = "desktop")]
impl Series {
    pub fn nearest(&self, time: f32) -> Option<&Sample> {
        let next = self
            .samples
            .partition_point(|sample| sample.time_seconds < time);
        match (
            next.checked_sub(1).and_then(|i| self.samples.get(i)),
            self.samples.get(next),
        ) {
            (Some(a), Some(b)) => {
                if (time - a.time_seconds) <= (b.time_seconds - time) {
                    Some(a)
                } else {
                    Some(b)
                }
            }
            (a, b) => a.or(b),
        }
    }
}
