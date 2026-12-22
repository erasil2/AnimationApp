use anyhow::{Context, Result, ensure};
use glam::{Quat, Vec3, Vec4};
use serde::{Deserialize, Serialize};

use crate::core::{Clip, Interpolation, PoseEdit, Property, Rig, Track};

pub const TIME_EPSILON: f32 = 0.000_01;

#[derive(Clone, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum KeyOperation {
    Upsert {
        time_seconds: f32,
        pose: PoseEdit,
    },
    Delete {
        node_id: usize,
        time_seconds: f32,
    },
    Move {
        node_id: usize,
        time_seconds: f32,
        to_seconds: f32,
    },
}

#[derive(Serialize)]
pub struct ChannelKey {
    pub node_id: usize,
    pub channel: Property,
    pub time_seconds: f32,
    pub value: Vec<f32>,
    pub interpolation: Interpolation,
}

pub fn valid_time(time: f32) -> Result<()> {
    ensure!(
        time.is_finite() && time >= 0.0,
        "Time must be finite and nonnegative"
    );
    Ok(())
}

pub fn key_index(times: &[f32], time: f32) -> Option<usize> {
    let index = times.partition_point(|&key| key < time);
    [Some(index), index.checked_sub(1)]
        .into_iter()
        .flatten()
        .find(|&i| {
            times
                .get(i)
                .is_some_and(|value| (value - time).abs() <= TIME_EPSILON)
        })
}

impl Clip {
    pub fn edit(&mut self, rig: &Rig, operations: Vec<KeyOperation>) -> Result<()> {
        ensure!(!operations.is_empty(), "Provide at least one key operation");
        for (index, operation) in operations.into_iter().enumerate() {
            self.edit_one(rig, operation)
                .with_context(|| format!("Key operation {index}"))?;
        }
        self.tracks.retain(|track| !track.times.is_empty());
        Ok(())
    }

    fn edit_one(&mut self, rig: &Rig, operation: KeyOperation) -> Result<()> {
        match operation {
            KeyOperation::Upsert { time_seconds, pose } => {
                valid_time(time_seconds)?;
                pose.validate(rig)?;
                let channels = [
                    (
                        Property::Translation,
                        pose.translation.map(|v| Vec3::from_array(v).extend(0.0)),
                    ),
                    (
                        Property::Rotation,
                        pose.rotation
                            .map(|q| Vec4::from_array(Quat::from_array(q).normalize().to_array())),
                    ),
                    (
                        Property::Scale,
                        pose.scale.map(|v| Vec3::from_array(v).extend(0.0)),
                    ),
                ];
                for (property, value) in channels {
                    if let Some(value) = value {
                        self.upsert(pose.node_id, property, time_seconds, value);
                    }
                }
                self.duration = self.duration.max(time_seconds);
            }
            KeyOperation::Delete {
                node_id,
                time_seconds,
            } => {
                valid_time(time_seconds)?;
                self.change_time(node_id, time_seconds, None)?;
            }
            KeyOperation::Move {
                node_id,
                time_seconds,
                to_seconds,
            } => {
                valid_time(time_seconds)?;
                valid_time(to_seconds)?;
                self.change_time(node_id, time_seconds, Some(to_seconds))?;
                self.duration = self.duration.max(to_seconds);
            }
        }
        Ok(())
    }

    fn upsert(&mut self, node: usize, property: Property, time: f32, value: Vec4) {
        let index = self
            .tracks
            .iter()
            .position(|track| track.node == node && track.property == property)
            .unwrap_or_else(|| {
                let index = self.tracks.len();
                self.tracks.push(Track {
                    node,
                    property,
                    interpolation: Interpolation::Linear,
                    times: Vec::new(),
                    values: Vec::new(),
                });
                index
            });
        let track = &mut self.tracks[index];
        let stride = track.stride();
        if let Some(key) = key_index(&track.times, time) {
            track.values[key * stride + stride / 2] = value;
            return;
        }
        let key = track.times.partition_point(|&key| key < time);
        track.times.insert(key, time);
        let triple = [Vec4::ZERO, value, Vec4::ZERO];
        let values = if stride == 3 {
            &triple[..]
        } else {
            &triple[1..2]
        };
        track
            .values
            .splice(key * stride..key * stride, values.iter().copied());
    }

    fn change_time(&mut self, node: usize, time: f32, destination: Option<f32>) -> Result<()> {
        let mut found = false;
        for track in self.tracks.iter_mut().filter(|track| track.node == node) {
            let Some(index) = key_index(&track.times, time) else {
                continue;
            };
            found = true;
            if let Some(new_time) = destination
                && let Some(other) = key_index(&track.times, new_time)
            {
                ensure!(
                    other == index,
                    "Another key already exists at {new_time} seconds on this channel"
                );
                continue;
            }
            let stride = track.stride();
            track.times.remove(index);
            let values: Vec<_> = track
                .values
                .drain(index * stride..(index + 1) * stride)
                .collect();
            if let Some(new_time) = destination {
                let target = track.times.partition_point(|&key| key < new_time);
                track.times.insert(target, new_time);
                track
                    .values
                    .splice(target * stride..target * stride, values);
            }
        }
        ensure!(found, "Joint {node} has no key at {time} seconds");
        Ok(())
    }

    pub fn keys(&self, node: Option<usize>) -> Vec<ChannelKey> {
        let mut result = Vec::new();
        for track in self
            .tracks
            .iter()
            .filter(|track| node.is_none_or(|node| node == track.node))
        {
            let stride = track.stride();
            for (index, &time_seconds) in track.times.iter().enumerate() {
                let value = track.values[index * stride + stride / 2].to_array();
                result.push(ChannelKey {
                    node_id: track.node,
                    channel: track.property,
                    time_seconds,
                    value: if track.property == Property::Rotation {
                        value.to_vec()
                    } else {
                        value[..3].to_vec()
                    },
                    interpolation: track.interpolation,
                });
            }
        }
        result.sort_by(|a, b| {
            a.time_seconds
                .total_cmp(&b.time_seconds)
                .then(a.node_id.cmp(&b.node_id))
        });
        result
    }

    pub fn validate(&self, rig: &Rig) -> Result<()> {
        valid_time(self.duration)?;
        let mut channels = std::collections::HashSet::new();
        for track in &self.tracks {
            ensure!(
                track.node < rig.nodes.len() && channels.insert((track.node, track.property)),
                "Invalid or duplicate animation channel"
            );
            let stride = track.stride();
            ensure!(
                !track.times.is_empty()
                    && track
                        .times
                        .iter()
                        .all(|&time| time.is_finite() && (0.0..=self.duration).contains(&time))
                    && track.times.windows(2).all(|pair| pair[0] < pair[1])
                    && track.values.len() == track.times.len() * stride
                    && track.values.iter().all(|value| value.is_finite()),
                "Invalid animation keys"
            );
            if track.property == Property::Rotation {
                ensure!(
                    track
                        .values
                        .iter()
                        .skip(stride / 2)
                        .step_by(stride)
                        .all(|q| {
                            let length = q.length_squared();
                            length.is_finite() && length > 1e-12
                        }),
                    "Invalid animation quaternion"
                );
            }
        }
        Ok(())
    }
}
