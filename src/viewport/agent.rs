//! Batch entry point for the desktop editor. It drives the same Figure commands
//! as the toolbar, without needing a display or an interactive file dialog.
use super::{
    Action, Editor,
    figure::{Command, Figure},
    workflow::create_avatar,
};
use crate::{
    core::{IkEdit, PoseEdit, Project, Rig},
    ik::ChainSetup,
    keys::KeyOperation,
    project_file,
};
use anyhow::{Context, Result, ensure};
use glam::{EulerRot, Quat, Vec3};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path, sync::Arc};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Job {
    rig: String,
    fps: u32,
    #[serde(default)]
    chains: Vec<ChainSetup>,
    #[serde(default)]
    hinges: Vec<Hinge>,
    shots: Vec<Shot>,
    #[serde(default)]
    smooth: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Hinge {
    joint: String,
    turn_axis: String,
    steps: i32,
    axis: String,
    limits: [f32; 2],
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Shot {
    frame: u32,
    #[serde(default)]
    ik_m: BTreeMap<String, Vec3>,
    #[serde(default)]
    rotate_deg: BTreeMap<String, Vec3>,
}
fn joint(p: &Project, name: &str) -> Result<usize> {
    let mut matches = p
        .rig()?
        .nodes
        .iter()
        .enumerate()
        .filter(|(_, n)| n.joint && n.name == name);
    let (id, _) = matches
        .next()
        .with_context(|| format!("Unknown joint {name}"))?;
    ensure!(matches.next().is_none(), "Ambiguous joint {name}");
    Ok(id)
}
fn axis(s: &str) -> Result<usize> {
    ["X", "Y", "Z"]
        .iter()
        .position(|&a| a == s)
        .context("Use axis X, Y or Z")
}
fn pose_frame(p: &Project, f: &mut Figure, id: usize, shot: &Shot) -> Result<()> {
    for (name, v) in &shot.rotate_deg {
        let n = joint(p, name)?;
        ensure!(
            !p.content
                .chains
                .iter()
                .any(|c| c.enabled && (c.root_id == n || c.mid_id == n)),
            "Use the IK tip for {name}"
        );
        let r = p.rig()?.nodes[n].rest;
        let a = *v * std::f32::consts::PI / 180.;
        let q = Quat::from_array(r.rotation) * Quat::from_euler(EulerRot::XYZ, a.x, a.y, a.z);
        f.stage_action(
            p,
            Action::Keys(
                id,
                KeyOperation::Upsert {
                    time_seconds: p.time,
                    pose: PoseEdit {
                        node_id: n,
                        rotation: Some(q.normalize().to_array()),
                        translation: None,
                        scale: None,
                    },
                },
            ),
        )?;
    }
    for (name, offset) in &shot.ik_m {
        let n = joint(p, name)?;
        let c = p
            .content
            .chains
            .iter()
            .find(|c| c.tip_id == n && c.enabled)
            .with_context(|| format!("No active IK for {name}"))?;
        let mut goal = c.goal;
        goal.target += *offset;
        f.stage_action(
            p,
            Action::Ik(
                c.id,
                IkEdit::SetGoal {
                    at: Some((id, p.time)),
                    goal,
                },
            ),
        )?;
    }
    Ok(())
}
fn play(p: &mut Project, f: &mut Figure, editor: &Editor, times: &[f32]) -> Result<Vec<Value>> {
    f.command(p, editor, None, Command::Frames)?;
    let mut out = Vec::new();
    for &time in times {
        ensure!((p.time - time).abs() < 1e-5, "Unexpected playback position");
        let pose = p.pose(p.clip_id, p.time)?;
        ensure!(pose.world.iter().all(|m| m.is_finite()), "Non-finite pose");
        let mut ik = BTreeMap::new();
        for c in p.content.chains.iter().filter(|c| c.enabled) {
            let solved = pose
                .ik
                .iter()
                .find(|s| s.chain_id == c.id)
                .context("Missing IK result")?;
            let angle = solved.bend_degrees.context("Unsupported IK pose")?;
            let rig = p.rig()?;
            let q = Quat::from_array(rig.nodes[c.mid_id].rest.rotation).inverse()
                * Quat::from_array(pose.local[c.mid_id].rotation);
            let err = q.xyz().cross(c.axis).length();
            ensure!(
                angle >= c.min_bend_degrees - 0.01
                    && angle <= c.max_bend_degrees + 0.01
                    && err < 0.001,
                "Hinge outside limits on {} at {time}s",
                c.name
            );
            ik.insert(&rig.nodes[c.tip_id].name,json!({"bend_deg":angle,"axis":c.axis,"off_axis":err,"position_m":solved.achieved_position,"residual_m":solved.residual_meters}));
        }
        out.push(json!({"frame":(time*f.fps as f32).round() as u32,"ik":ik}));
        ensure!(
            f.advance_frames(p, 1. / f.fps as f32),
            "Playback interrupted"
        );
    }
    p.playing = false;
    p.time = 0.;
    Ok(out)
}
pub(crate) fn run(input: &Path, output: &Path) -> Result<()> {
    ensure!(
        output
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("animproj")),
        "Use an .animproj output"
    );
    ensure!(
        !output.try_exists()?,
        "Output already exists. Choose a new path"
    );
    let raw = std::fs::read_to_string(input)?;
    let job: Job = serde_json::from_str(raw.trim_start_matches('\u{feff}'))?;
    ensure!(
        [6, 8, 12, 15, 24, 25, 30, 48, 50, 60, 120].contains(&job.fps),
        "Choose an FPS offered in the editor"
    );
    let last = job
        .shots
        .iter()
        .map(|s| s.frame)
        .max()
        .context("No shots")?;
    ensure!(
        last < 3600 * job.fps && job.shots.iter().any(|s| s.frame == 0),
        "Include frame 0 and keep the clip under one hour"
    );
    let fps = job.fps as f32;
    let mut p = Project::default();
    match job.rig.as_str() {
        "R6" | "R15" => create_avatar(&mut p, job.rig == "R15")?,
        path => {
            let path = input.parent().unwrap_or(Path::new(".")).join(path);
            ensure!(
                path.extension()
                    .is_some_and(|s| s.eq_ignore_ascii_case("glb")),
                "Expected R6, R15 or a GLB"
            );
            p.replace(Rig::import(&path)?);
            p.create_clip(p.revision, "Take 1".into(), 1.)?;
        }
    }
    let id = p.clip_id.context("No active take")?;
    Arc::make_mut(&mut p.content.clips[id]).duration = (last + 1) as f32 / fps;
    for setup in job.chains {
        p.create_ik(p.revision, setup)?;
    }
    for h in job.hinges {
        let n = joint(&p, &h.joint)?;
        let mut r = p.rule(n);
        let idx = axis(&h.axis)?;
        let turn = [Vec3::X, Vec3::Y, Vec3::Z][axis(&h.turn_axis)?];
        r.frame = (r.frame
            * Quat::from_axis_angle(turn, (h.steps % 8) as f32 * std::f32::consts::FRAC_PI_4))
        .normalize();
        r.enabled = true;
        r.hinge = Some(idx);
        r.axes = [false; 3];
        r.axes[idx] = true;
        r.bounds[idx] = h.limits;
        p.set_rule(n, r)
            .with_context(|| format!("Hinge {}", h.joint))?;
    }
    let mut f = Figure::default();
    f.enabled = true;
    f.fps = job.fps;
    f.to = last;
    let editor = Editor::default();
    let mut frames = std::collections::BTreeSet::new();
    for shot in &job.shots {
        p.set_view(Some(id), shot.frame as f32 / fps)?;
        pose_frame(&p, &mut f, id, shot).with_context(|| format!("Frame {}", shot.frame))?;
        f.command(&mut p, &editor, None, Command::Shoot)?;
        frames.insert(shot.frame);
    }
    let times: Vec<_> = frames.iter().map(|&n| n as f32 / fps).collect();
    ensure!(f.times(&p).len() == times.len(), "Unexpected key count");
    let before = play(&mut p, &mut f, &editor, &times)?;
    if job.smooth && last > 0 {
        f.command(&mut p, &editor, None, Command::Preview)?;
        f.command(&mut p, &editor, None, Command::Apply)?;
        p.playing = false;
        p.time = 0.;
    }
    let parent = output
        .parent()
        .filter(|s| !s.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let temp = tempfile::tempdir_in(parent)?;
    let pending = temp.path().join("take.animproj");
    p.save(&pending)?;
    let (rig, saved) = project_file::open(&pending)?;
    let mut check = Project::default();
    check.load(rig, saved, &pending);
    ensure!(
        f.times(&check) == f.times(&p) && check.content.rules == p.content.rules,
        "Reload changed keys or joint settings"
    );
    for &t in &times {
        let a = p.pose(Some(id), t)?;
        let b = check.pose(Some(id), t)?;
        ensure!(
            a.world
                .iter()
                .zip(&b.world)
                .all(|(a, b)| a.abs_diff_eq(*b, 1e-5)),
            "Reload changed pose at {t}s"
        );
    }
    let verified = play(&mut check, &mut f, &editor, &times)?;
    ensure!(
        before == verified,
        "Playback changed after smoothing or reload"
    );
    std::fs::hard_link(&pending, output)
        .context("Cannot install verified project without overwriting")?;
    println!(
        "{}",
        json!({"verified":true,"rig":job.rig,"fps":job.fps,"shots":job.shots.len(),"retakes":job.shots.len()-times.len(),"playback":verified,"path":output})
    );
    Ok(())
}
