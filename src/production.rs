pub mod montage;
pub mod transfer;
// Render a motion into an independent FK project. Always sample the solved
// input, and never solve IK a second time on the generated joint tracks.
use crate::core::{Clip, EditState, Interpolation, LocalTransform, Project, Property, Track};
use anyhow::{Context, Result, ensure};
use glam::{Quat, Vec3, Vec4};
use std::path::Path;
use std::sync::Arc;

pub fn mix(a: LocalTransform, b: LocalTransform, w: f32) -> LocalTransform {
    if w <= 0. {
        return a;
    }
    if w >= 1. {
        return b;
    }
    LocalTransform {
        translation: Vec3::from(a.translation)
            .lerp(b.translation.into(), w)
            .into(),
        scale: Vec3::from(a.scale).lerp(b.scale.into(), w).into(),
        rotation: Quat::from_array(a.rotation)
            .normalize()
            .slerp(Quat::from_array(b.rotation).normalize(), w)
            .normalize()
            .to_array(),
    }
}

pub fn grid(duration: f32, fps: u32, extra: &[f32]) -> Result<Vec<f32>> {
    ensure!(
        (1..=240).contains(&fps) && duration.is_finite() && duration >= 0.001,
        "Choose at least 1 ms and 1–240 FPS"
    );
    let n = (duration * fps as f32).round().max(1.) as usize;
    ensure!(
        n <= 12000 && extra.len() <= 4096,
        "Shorten the animation or lower FPS"
    );
    let mut times = Vec::with_capacity(n + extra.len() + 1);
    times.extend([0., duration]);
    times.extend(
        extra
            .iter()
            .copied()
            .filter(|t| *t > 0.00001 && duration - *t > 0.00001),
    );
    times.sort_by(f32::total_cmp);
    times.dedup_by(|a, b| (*a - *b).abs() <= 0.00001);
    let landmarks = times.len();
    for i in 1..n {
        let t = duration * (i as f32 / n as f32);
        let j = times[..landmarks].partition_point(|v| *v < t);
        if j > 0 && j < landmarks && t - times[j - 1] > 0.00001 && times[j] - t > 0.00001 {
            times.push(t);
        }
    }
    times.sort_by(f32::total_cmp);
    Ok(times)
}

pub fn render(
    target: &Project,
    name: &str,
    times: &[f32],
    mut sample: impl FnMut(f32) -> Result<Vec<LocalTransform>>,
) -> Result<Project> {
    let rig = target.rig()?;
    let duration = *times.last().context("No samples")?;
    ensure!(
        !name.trim().is_empty() && name.chars().count() <= 96,
        "Use a clip name of 1–96 characters"
    );
    ensure!(
        rig.nodes.len().saturating_mul(times.len()) <= 1_000_000,
        "Too many transforms. Lower FPS or trim the input."
    );
    let mut tracks = Vec::new();
    let mut used = vec![false; rig.nodes.len()];
    for clip in &target.content.clips {
        for t in &clip.tracks {
            used[t.node] = true;
        }
    }
    for (node, n) in rig.nodes.iter().enumerate() {
        if !n.joint && !used[node] {
            continue;
        }
        for property in [Property::Translation, Property::Rotation, Property::Scale] {
            tracks.push(Track {
                node,
                property,
                interpolation: Interpolation::Linear,
                times: times.to_vec(),
                values: Vec::with_capacity(times.len()),
            });
        }
    }
    for &t in times {
        let row = sample(t)?;
        ensure!(
            row.len() == rig.nodes.len(),
            "Pose does not match output rig"
        );
        for tr in &mut tracks {
            let v = row[tr.node];
            let value = match tr.property {
                Property::Translation => Vec3::from(v.translation).extend(0.),
                Property::Scale => Vec3::from(v.scale).extend(0.),
                Property::Rotation => {
                    let q = Vec4::from(v.rotation).normalize();
                    if tr.values.last().is_some_and(|a| a.dot(q) < 0.) {
                        -q
                    } else {
                        q
                    }
                }
            };
            ensure!(value.is_finite(), "Invalid output transform at {t}");
            tr.values.push(value);
        }
    }
    let mut out = target.scratch();
    out.content = EditState {
        clips: vec![Arc::new(Clip {
            name: name.into(),
            duration,
            tracks,
        })],
        props: target.content.props.clone(),
        collisions: target.content.collisions.clone(),
        hitboxes: target.content.hitboxes.clone(),
        masses: target.content.masses.clone(),
        ..Default::default()
    };
    out.clip_id = Some(0);
    out.time = 0.;
    Ok(out)
}
pub fn save(p: &Project, path: &Path) -> Result<()> {
    ensure!(
        path.is_absolute() && crate::project_file::is_project(path) && !path.try_exists()?,
        "Choose a new absolute .animproj path"
    );
    p.content.validate(p.rig()?)?;
    crate::project_file::checkpoint(p, path)?;
    Ok(())
}
