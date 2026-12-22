//! Key reduction on solved FK tracks, verified in rig space and at weapon ends.
use crate::{
    core::{Pose, Project, Property, Track},
    production::{grid, render},
};
use anyhow::{Context, Result, ensure};
use glam::{Quat, Vec4};
use serde::Serialize;
use std::{collections::BTreeSet, sync::Arc};

fn quat(a: Vec4) -> Quat {
    Quat::from_array(a.to_array()).normalize()
}
fn angle(a: Quat, b: Quat) -> f32 {
    let q = a.inverse() * b;
    2. * q.xyz().length().atan2(q.w.abs()).to_degrees()
}
fn reduce(track: &mut Track, pos: f32, deg: f32) {
    let n = track.times.len();
    let rotation = track.property == Property::Rotation;
    let eps = match track.property {
        Property::Rotation => deg,
        Property::Scale => 1e-6,
        _ => pos,
    };
    let mut keep = vec![false; n];
    keep[0] = true;
    keep[n - 1] = true;
    let mut spans = vec![(0, n - 1)];
    while let Some((l, r)) = spans.pop() {
        let (a, b) = (track.values[l], track.values[r]);
        let mut peak = eps;
        let mut split = None;
        for i in l + 1..r {
            let u = (track.times[i] - track.times[l]) / (track.times[r] - track.times[l]);
            let v = track.values[i];
            let e = if rotation {
                angle(quat(a).slerp(quat(b), u), quat(v))
            } else {
                a.lerp(b, u).distance(v)
            };
            if e > peak {
                peak = e;
                split = Some(i);
            }
        }
        if let Some(i) = split {
            keep[i] = true;
            spans.extend([(l, i), (i, r)]);
        }
    }
    let mut i = 0;
    track.times.retain(|_| {
        i += 1;
        keep[i - 1]
    });
    i = 0;
    track.values.retain(|_| {
        i += 1;
        keep[i - 1]
    });
}
#[derive(Default, Serialize)]
pub struct ErrorReport {
    pub samples: usize,
    pub max_position_m: f32,
    pub max_angle_deg: f32,
    pub max_blade_m: f32,
    pub worst_node: Option<usize>,
    pub position_time: f32,
    pub angle_time: f32,
    pub blade_time: f32,
}
pub fn keys(p: &Project) -> Result<usize> {
    Ok(p.clip(p.clip_id.context("Choose clip")?)?
        .tracks
        .iter()
        .map(|t| t.times.len())
        .sum())
}
fn landmarks(p: &Project) -> Result<Vec<f32>> {
    let i = p.clip_id.context("Choose clip")?;
    let mut t = p.graph_times();
    t.extend(p.body_times());
    for track in &p.clip(i)?.tracks {
        t.extend_from_slice(&track.times);
    }
    if let Some(a) = p.attack() {
        t.extend(a.events.iter().map(|e| e.time_seconds));
        t.extend(a.windows().flatten());
    }
    if let Some(b) = p.body_config() {
        t.extend(
            b.contacts
                .iter()
                .flat_map(|c| [c.from_seconds, c.to_seconds]),
        );
    }
    for c in &p.content.chains {
        if let Some(keys) = c.keys.get(&i) {
            t.extend(keys.iter().map(|k| k.time_seconds));
        }
    }
    for c in &p.content.appendages {
        if let Some(keys) = c.keys.get(&i) {
            t.extend(keys.iter().map(|k| k.time_seconds));
        }
    }
    t.sort_by(f32::total_cmp);
    t.dedup();
    Ok(t)
}
fn sample_times(p: &Project, fps: u32) -> Result<Vec<f32>> {
    ensure!((1..=240).contains(&fps), "Use 1–240 FPS");
    let base = grid(p.duration(), fps, &landmarks(p)?)?;
    let mut times = vec![0.];
    for v in base.windows(2) {
        if v[1] - v[0] > 0.000025 {
            times.push((v[0] + v[1]) * 0.5);
        }
        times.push(v[1]);
    }
    ensure!(
        times.len() <= 6400 && times.len().saturating_mul(p.rig()?.nodes.len()) <= 400000,
        "Shorten clip or reduce FPS"
    );
    Ok(times)
}
fn blade(p: &Project, pose: &Pose) -> Result<Option<[glam::Vec3; 2]>> {
    p.attack()
        .filter(|a| a.prop_id.is_some())
        .map(|a| a.blade(p, pose))
        .transpose()
}
fn compare(a: &Project, b: &Project, times: &[f32], poses: &[Pose]) -> Result<ErrorReport> {
    let rig = a.rig()?;
    let other = b.rig()?;
    ensure!(
        rig.nodes.len() == other.nodes.len()
            && rig
                .nodes
                .iter()
                .zip(&other.nodes)
                .all(|(x, y)| x.name == y.name && x.parent == y.parent && x.joint == y.joint)
            && (a.duration() - b.duration()).abs() < 0.00001,
        "Compare the same skeleton and duration"
    );
    let mut out = ErrorReport {
        samples: times.len(),
        ..Default::default()
    };
    for (&t, first) in times.iter().zip(poses) {
        let second = b.pose(b.clip_id, t.min(b.duration()))?;
        for (i, _) in rig.nodes.iter().enumerate().filter(|(_, v)| v.joint) {
            let dist = first.world[i].w_axis.distance(second.world[i].w_axis);
            if dist > out.max_position_m {
                out.max_position_m = dist;
                out.worst_node = Some(i);
                out.position_time = t;
            }
            let diff = angle(
                Quat::from_array(first.local[i].rotation).normalize(),
                Quat::from_array(second.local[i].rotation).normalize(),
            );
            if diff > out.max_angle_deg {
                out.max_angle_deg = diff;
                out.angle_time = t;
            }
        }
        if let Some(points) = blade(a, first)? {
            let target = blade(b, &second)?.context("Weapon missing in candidate")?;
            for (x, y) in points.into_iter().zip(target) {
                let d = x.distance(y);
                if d > out.max_blade_m {
                    out.max_blade_m = d;
                    out.blade_time = t;
                }
            }
        }
    }
    Ok(out)
}
pub fn measure(a: &Project, b: &Project, fps: u32) -> Result<ErrorReport> {
    let mut times = sample_times(a, fps)?;
    times.extend(sample_times(b, fps)?);
    times.sort_by(f32::total_cmp);
    times.dedup();
    let frames = times
        .iter()
        .map(|&t| a.pose(a.clip_id, t.min(a.duration())))
        .collect::<Result<Vec<_>>>()?;
    compare(a, b, &times, &frames)
}
pub fn optimize(
    p: &Project,
    fps: u32,
    pos: f32,
    deg: f32,
) -> Result<(Project, ErrorReport, usize)> {
    ensure!(
        (0.000001..=0.10).contains(&pos) && (0.001..=15.).contains(&deg),
        "Use 0.001–100 mm and 0.001–15 degrees"
    );
    let id = p.clip_id.context("Select a clip")?;
    let times = sample_times(p, fps)?;
    let frames = times
        .iter()
        .map(|&t| p.pose(Some(id), t))
        .collect::<Result<Vec<_>>>()?;
    let mut dense = render(p, "Optimized FK", &times, |t| {
        let i = times.binary_search_by(|x| x.total_cmp(&t)).unwrap();
        Ok(frames[i].local.clone())
    })?;
    if let Some(a) = p.attack() {
        dense.content.attacks.insert(0, a.clone());
    }
    if let Some(s) = p.content.sequences.get(&id) {
        dense.content.sequences.insert(0, s.clone());
    }
    if let Some(s) = p.reel() {
        dense.content.reels.insert(0, s.clone());
    }
    let before = keys(&dense)?;
    let collisions = |project: &Project, pose: &Pose| {
        project
            .contacts_at(pose)
            .into_iter()
            .filter(|h| h.exceeded)
            .map(|h| (h.part, h.target))
            .collect::<BTreeSet<_>>()
    };
    let hit_times = |v: &Project| -> Result<Vec<_>> {
        if let Some(a) = v
            .attack()
            .filter(|a| a.prop_id.is_some() && !a.targets.is_empty())
        {
            Ok(v.weapon_report(a.clone(), 240)?.hits)
        } else {
            Ok(vec![])
        }
    };
    let hits = hit_times(p)?;
    for factor in [1., 0.25, 0.0625, 0.015625, 0.001, 0.] {
        let mut out = dense.scratch();
        if factor > 0. {
            for track in &mut Arc::make_mut(&mut out.content.clips[0]).tracks {
                reduce(track, pos * factor, deg * factor);
            }
        }
        let err = compare(p, &out, &times, &frames)?;
        if err.max_position_m.max(err.max_blade_m) > pos || err.max_angle_deg > deg {
            continue;
        }
        if p.content.collisions_on() {
            let mut changed = false;
            for (&time, frame) in times.iter().zip(&frames) {
                if collisions(p, frame) != collisions(&out, &out.pose(Some(0), time)?) {
                    changed = true;
                    break;
                }
            }
            if changed {
                continue;
            }
        }
        let after = hit_times(&out)?;
        if hits.len() != after.len()
            || hits.iter().zip(after).any(|(x, y)| {
                x.target_index != y.target_index
                    || (x.first_seconds - y.first_seconds).abs() > 1. / 240.
                    || (x.last_seconds - y.last_seconds).abs() > 1. / 240.
            })
        {
            continue;
        }
        out.content.validate(out.rig()?)?;
        return Ok((out, err, before));
    }
    anyhow::bail!("Tolerance or contact checks failed. Increase sampling FPS.")
}
