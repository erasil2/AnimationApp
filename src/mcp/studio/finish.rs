//! Shared editor/MCP presentation and delivery operations.
use super::*;
use crate::{
    cinema::Reel,
    production::{self, montage},
    reduce,
};
use std::io::Write;
use std::path::PathBuf;
use tempfile::NamedTempFile;

pub(super) const TOOLS: [&str; 7] = [
    "get_cinematic",
    "sample_cinematic",
    "render_cinematic",
    "optimize_animation",
    "measure_animation_error",
    "audit_clips",
    "export_gameplay_json",
];

fn source(path: &Path) -> Result<Project> {
    ensure!(
        path.is_absolute() && project_file::is_project(path),
        "Use an absolute .animproj path"
    );
    let (rig, saved) = project_file::open(path)?;
    let mut p = Project::default();
    p.load(rig, saved, path);
    Ok(p)
}
fn options(p: &Project, reel: &Reel, t: f32) -> Result<Value> {
    let shot = reel.sample(p.duration(), t);
    Ok(
        json!({"time_seconds":shot.source_seconds,"cinema_camera":shot.camera,"cinema_trail":reel.trail_seconds,"bones":p.rig()?.surfaces.is_empty()}),
    )
}
pub(crate) fn frame(p: &Project, reel: &Reel, t: f32, size: usize) -> Result<Vec<u8>> {
    let args = options(p, reel, t)?;
    Ok(render::draw(p, &args, size, None)?.rgb)
}
fn cinematic(p: &Project, name: &str, a: &Value) -> Result<Value> {
    let s: Reel = if let Some(v) = opt(a, "reel")? {
        v
    } else if let Some(v) = p.reel() {
        v.clone()
    } else {
        Reel::preset(p)?
    };
    s.validate(p.duration())?;
    let d = s.duration(p.duration());
    let time = opt(a, "display_seconds")?.unwrap_or_else(|| s.display_at(p.time));
    ensure!((0.0..=d).contains(&time), "Outside presentation");
    let mut result = json!({"revision":p.revision,"clip_id":p.clip_id,"saved":p.reel().is_some(),"display_duration":d,"source_duration":p.duration(),"shot":s.sample(p.duration(),time)});
    if name == "get_cinematic" {
        result["reel"] = json!(s);
        return Ok(result);
    }
    let fps = rate(a)?;
    let count = inspection::frame_count(0., d, fps);
    if name == "sample_cinematic" {
        ensure!(count <= 2400, "Lower sample rate");
        result["samples"] = json!(
            (0..=count)
                .map(|i| s.sample(
                    p.duration(),
                    if i == count { d } else { i as f32 / fps as f32 }
                ))
                .collect::<Vec<_>>()
        );
        return Ok(result);
    }
    let path = PathBuf::from(field::<String>(a, "path")?);
    ensure!(
        path.is_absolute() && !path.try_exists()?,
        "Choose a NEW absolute PNG or AVI file"
    );
    let size = opt::<usize>(a, "size")?.unwrap_or(480);
    ensure!((128..=1024).contains(&size), "Size must be 128–1024");
    if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("png"))
    {
        let mut args = options(p, &s, time)?;
        args["path"] = json!(path);
        args["size"] = json!(size);
        render::run(p, &args, p.revision)?;
        result["frame_count"] = json!(1);
    } else {
        ensure!(
            path.extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("avi"))
                && count <= 3600
                && count * size * size <= 600_000_000,
            "Use a shorter AVI, reduce FPS or size"
        );
        let mut tmp = NamedTempFile::new_in(path.parent().context("Missing directory")?)?;
        let times: Vec<_> = (0..count).map(|i| i as f32 / fps as f32).collect();
        inspection::avi::encode(&mut tmp, size, fps, &times, |t| frame(p, &s, t, size))?;
        tmp.persist_noclobber(&path)?;
        result["frame_count"] = json!(count);
        result["fps"] = json!(fps);
    }
    result["path"] = json!(path);
    Ok(result)
}
fn audit(p: &Project, a: &Value) -> Result<Value> {
    let fps = rate(a)?;
    let mut r = inspection::run(p, "analyze_animation", a)?;
    let (dist, angle) = montage::seam(p)?;
    let looped = opt(a, "looped")?.unwrap_or(false);
    let loop_ok = dist <= 0.005 && angle <= 1.;
    let balance = if p.body_config().is_some_and(|b| b.enabled) {
        Some(mechanics::scan(p, a)?)
    } else {
        None
    };
    let mut problems = vec![];
    if let Some(attack) = p
        .attack()
        .filter(|v| v.prop_id.is_some() && !v.markers_only && !v.targets.is_empty())
    {
        let hits = p.weapon_report(attack.clone(), fps.max(120))?.hits;
        for e in attack
            .events
            .iter()
            .filter(|e| e.name.eq_ignore_ascii_case("Impact"))
        {
            if !hits
                .iter()
                .any(|h| e.time_seconds >= h.first_seconds && e.time_seconds <= h.last_seconds)
            {
                problems.push(json!({"type":"unmatched_impact","time_seconds":e.time_seconds}));
            }
        }
        for [start, end] in attack.windows() {
            if !hits
                .iter()
                .any(|h| h.first_seconds >= start && h.first_seconds <= end)
            {
                problems.push(json!({"type":"empty_hit_window","time_seconds":start}));
            }
        }
        r["hits"] = json!(hits);
    }
    let passed = (!looped || loop_ok)
        && r["issue_count"] == 0
        && problems.is_empty()
        && balance.as_ref().is_none_or(|v| v["issue_count"] == 0);
    r["seam"] = json!({"position_m":dist,"rotation_deg":angle,"within_limits":loop_ok});
    r["anchors"] = json!(balance);
    r["contact_issues"] = json!(problems);
    r["passed"] = json!(passed);
    r["name"] = json!(p.clip(p.clip_id.unwrap())?.name);
    Ok(r)
}
fn gameplay(p: &Project, fps: u32, root: Option<usize>) -> Result<Value> {
    let id = p.clip_id.context("Select a clip")?;
    let clip = p.clip(id)?;
    let sequence = p.content.sequences.get(&id);
    let (mode, node, samples) = if let Some(v) = sequence {
        ensure!(
            root.is_none_or(|r| r == v.plan.root_id),
            "Use the stored root of this montage"
        );
        (v.plan.root_mode, v.plan.root_id, v.trajectory.clone())
    } else {
        let node = root.unwrap_or(montage::Plan::initial(p)?.root_id);
        (
            montage::RootMode::Keep,
            node,
            montage::measure(p, node, fps)?,
        )
    };
    let track = p.attack();
    let contacts = p
        .body_config()
        .filter(|b| b.enabled)
        .map(|b| b.contacts)
        .unwrap_or_default();
    Ok(
        json!({"clip_id":id,"name":clip.name,"duration_seconds":clip.duration,
        "events":track.map(|a|a.events.clone()).unwrap_or_default(),"hit_windows":track.map(|a|a.windows().collect::<Vec<_>>()).unwrap_or_default(),
        "sections":sequence.map(|v|v.sections.clone()).unwrap_or_default(),"contacts":contacts,
        "root_motion":{"mode":mode,"node_id":node,"name":p.rig()?.nodes[node].name,"samples":samples}}),
    )
}
pub(crate) fn run(p: &Project, name: &str, a: &Value) -> Result<Value> {
    if name.ends_with("_cinematic") {
        return cinematic(p, name, a);
    }
    let fps = rate(a)?;
    let mut result = json!({"revision":p.revision,"clip_id":p.clip_id});
    if name == "measure_animation_error" {
        let b = source(Path::new(&field::<String>(a, "path")?))?;
        result["error"] = json!(reduce::measure(p, &b, fps)?);
    } else if name == "optimize_animation" {
        let pos = opt(a, "position_m")?.unwrap_or(0.002);
        let deg = opt(a, "angle_deg")?.unwrap_or(0.25);
        let (out, err, dense) = reduce::optimize(p, fps, pos, deg)?;
        let path = opt::<String>(a, "path")?;
        let count = reduce::keys(&out)?;
        let before = reduce::keys(p)?;
        if let Some(file) = &path {
            production::save(&out, Path::new(file))?;
        }
        result["source_track_keys"] = json!(before);
        result["dense_fk_keys"] = json!(dense);
        result["output_keys"] = json!(count);
        result["error"] = json!(err);
        result["path"] = json!(path);
    } else {
        let ids: Vec<usize> =
            opt(a, "clip_ids")?.unwrap_or_else(|| (0..p.content.clips.len()).collect());
        let paths: Vec<PathBuf> = opt(a, "projects")?.unwrap_or_default();
        ensure!(
            (1..=64).contains(&(ids.len() + paths.len())),
            "Select 1–64 clips or projects"
        );
        let mut rows = vec![];
        let mut snap = p.scratch();
        for id in ids {
            snap.set_view(Some(id), 0.)?;
            let mut row = if name == "audit_clips" {
                audit(&snap, a)?
            } else {
                gameplay(&snap, fps, opt(a, "root_id")?)?
            };
            row["revision"] = json!(p.revision);
            rows.push(row);
        }
        for path in paths {
            let other = source(&path).and_then(|o| audit(&o, a));
            let mut row = other.unwrap_or_else(|e| json!({"passed":false,"error":e.to_string()}));
            row["project"] = json!(path.file_name());
            rows.push(row);
        }
        if name == "audit_clips" {
            result["passed"] = json!(rows.iter().all(|v| v["passed"] == true));
            result["clips"] = json!(rows);
        } else {
            let path = PathBuf::from(field::<String>(a, "path")?);
            ensure!(
                path.is_absolute()
                    && path
                        .extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case("json"))
                    && !path.try_exists()?,
                "Use a new absolute JSON path"
            );
            let mut tmp = NamedTempFile::new_in(path.parent().context("Directory required")?)?;
            result["clip_count"] = json!(rows.len());
            serde_json::to_writer_pretty(
                &mut tmp,
                &json!({"format":"animationapp.gameplay.v1","units":{"time":"seconds","length":"metres","rotation":"degrees"},"root_space":"parent, Y up, relative to start","clips":rows}),
            )?;
            tmp.flush()?;
            tmp.persist_noclobber(&path)?;
            result["path"] = json!(path);
        }
    }
    Ok(result)
}
