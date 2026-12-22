//! Non-destructive reviews on a frozen revision. Both UI and stdio use this module.
use super::*;
use std::path::PathBuf;
use tempfile::NamedTempFile;
pub(super) mod avi;
mod diagnostics;

pub(crate) const TOOLS: [&str; 5] = [
    "create_checkpoint",
    "render_motion_sheet",
    "render_animation_video",
    "analyze_animation",
    "compare_animation_versions",
];

pub(crate) fn snapshot(p: &Project) -> Result<Project> {
    check_preview(p)?;
    ensure!(
        !p.has_pose_overrides(),
        "Capture or discard temporary pose edits first"
    );
    p.rig()?;
    let mut frozen = p.scratch();
    frozen.revision = p.revision;
    Ok(frozen)
}

fn output(a: &Value, ext: &str) -> Result<PathBuf> {
    let path = PathBuf::from(field::<String>(a, "path")?);
    ensure!(
        path.is_absolute()
            && path
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case(ext))
            && !path.try_exists()?,
        "Choose a new absolute .{ext} path"
    );
    Ok(path)
}

fn reference(p: &Project, a: &Value) -> Result<Project> {
    let path = PathBuf::from(field::<String>(a, "baseline_path")?);
    ensure!(
        path.is_absolute() && project_file::is_project(&path),
        "Choose an absolute .animproj baseline"
    );
    let (rig, saved) = project_file::open(&path)?;
    ensure!(
        rig.source_glb == p.rig()?.source_glb,
        "Both versions must use the same source GLB"
    );
    let mut baseline = Project::default();
    baseline.load(rig, saved, &path);
    ensure!(baseline.duration() > 0., "Checkpoint needs an active clip");
    Ok(baseline)
}

pub(crate) fn run(p: &Project, name: &str, a: &Value) -> Result<Value> {
    let mut out =
        json!({"revision":p.revision,"clip_id":p.clip_id,"duration_seconds":p.duration()});
    if name == "create_checkpoint" {
        let path = output(a, "animproj")?;
        project_file::checkpoint(p, &path)?;
        out["path"] = json!(path);
        out["time_seconds"] = json!(p.time);
        return Ok(out);
    }
    let (start, end) = bounds(p, a)?;
    let fps = rate(a)?;
    out["fps"] = json!(fps);
    out["from_seconds"] = json!(start);
    out["to_seconds"] = json!(end);
    if name == "analyze_animation" {
        diagnostics::analyze(p, a, &mut out, start, end, fps)?;
        return Ok(out);
    }
    let video = name == "render_animation_video";
    let path = output(a, if video { "avi" } else { "png" })?;
    let mut file = NamedTempFile::new_in(path.parent().context("Directory required")?)?;
    let n = opt::<usize>(a, "size")?.unwrap_or(if video { 512 } else { 256 });
    ensure!((128..=1024).contains(&n), "Size must be 128..1024");
    let count = if video {
        let frames = frame_count(start, end, fps);
        ensure!(
            frames <= 3600 && frames * n * n <= 600_000_000,
            "Reduce video size, fps or duration"
        );
        frames
    } else {
        let count = opt::<usize>(a, "samples")?.unwrap_or(8);
        ensure!((2..=24).contains(&count), "Use 2..24 samples");
        count
    };
    let baseline = (name == "compare_animation_versions")
        .then(|| reference(p, a))
        .transpose()?;
    let times: Vec<f32> = (0..count)
        .map(|i| {
            if video {
                (start + i as f32 / fps as f32).min(end)
            } else if i == count - 1 {
                end
            } else {
                (start + (end - start) * (i as f32 / (count - 1) as f32)).min(end)
            }
        })
        .collect();
    let normalized = |b: &Project, t: f32| (t / p.duration()).clamp(0., 1.) * b.duration();
    let mut lo = Vec3::splat(f32::INFINITY);
    let mut hi = -lo;
    for &t in &times {
        render::expand(p, a, t, &mut lo, &mut hi)?;
        if let Some(b) = &baseline {
            render::expand(b, a, normalized(b, t), &mut lo, &mut hi)?;
        }
    }
    ensure!(lo.is_finite() && hi.is_finite(), "Invalid bounds");
    let camera = (
        (lo + hi) * 0.5,
        n as f32 * 0.88 / (hi - lo).truncate().max_element().max(0.001),
    );
    let mut options = a.clone();
    if options.get("bones").is_none() {
        options["bones"] = json!(p.rig()?.surfaces.is_empty());
    }
    let draw = |src: &Project, t: f32| -> Result<Vec<u8>> {
        let mut v = options.clone();
        v["time_seconds"] = json!(t);
        Ok(render::draw(src, &v, n, Some(camera))?.rgb)
    };
    out["path"] = json!(path);
    out["size"] = json!(n);
    out["frame_count"] = json!(count);
    if video {
        avi::encode(&mut file, n, fps, &times, |t| draw(p, t))?;
        out["codec"] = json!("MJPEG");
        out["video_seconds"] = json!(count as f32 / fps as f32);
    } else {
        let pairs = baseline.is_some();
        let cols = count.min(if pairs { 3 } else { 4 });
        let rows = count.div_ceil(cols);
        let tile = n + 4;
        let width = tile * cols * if pairs { 2 } else { 1 };
        let height = (tile + 20) * rows;
        let mut canvas = [10, 15, 24].repeat(width * height);
        let mut deltas = vec![];
        let mut peak = 0f32;
        let mut rotation = 0f32;
        for (i, &time) in times.iter().enumerate() {
            let y = (i / cols) * (tile + 20) + 2;
            let x = (i % cols) * tile * if pairs { 2 } else { 1 } + 2;
            let mut paste =
                |src: &Project, t: f32, dx: usize, tag: &str, color: [u8; 3]| -> Result<()> {
                    let img = draw(src, t)?;
                    for (r, line) in img.chunks_exact(n * 3).enumerate() {
                        let k = ((y + r) * width + x + dx) * 3;
                        canvas[k..k + line.len()].copy_from_slice(line);
                    }
                    let label = format!("{tag}{}", (t * fps as f32).round() as u64);
                    caption(&mut canvas, width, x + dx, y + n + 4, &label, color);
                    Ok(())
                };
            if let Some(b) = &baseline {
                let t = normalized(b, time);
                paste(b, t, 0, "A ", [255, 184, 99])?;
                paste(p, time, tile, "B ", [80, 226, 210])?;
                let first = b.pose(b.clip_id, t)?;
                let second = p.pose(p.clip_id, time)?;
                let mut pos = 0f32;
                let mut angle = 0f32;
                let mut joint = None;
                let mut rotated = None;
                for (id, node) in p.rig()?.nodes.iter().enumerate().filter(|(_, n)| n.joint) {
                    let d = first.world[id].w_axis.distance(second.world[id].w_axis);
                    let q = |pose: &crate::core::Pose| {
                        Quat::from_array(pose.local[id].rotation).normalize()
                    };
                    let deg = diagnostics::angle(q(&first), q(&second));
                    if d > pos {
                        pos = d;
                        joint = Some(&node.name);
                    }
                    if deg > angle {
                        angle = deg;
                        rotated = Some(&node.name);
                    }
                }
                peak = peak.max(pos);
                rotation = rotation.max(angle);
                deltas.push(json!({"baseline_seconds":t,"time_seconds":time,"max_position_m":pos,"position_joint":joint,"max_rotation_deg":angle,"rotation_joint":rotated}));
            } else {
                paste(p, time, 0, "F ", [80, 226, 210])?;
            }
        }
        if let Some(b) = baseline {
            out["baseline_duration_seconds"] = json!(b.duration());
            out["baseline_clip_id"] = json!(b.clip_id);
            out["differences"] = json!(deltas);
            out["max_position_m"] = json!(peak);
            out["max_rotation_deg"] = json!(rotation);
        }
        out["times_seconds"] = json!(times);
        out["width"] = json!(width);
        out["height"] = json!(height);
        let mut enc = png::Encoder::new(&mut file, width as u32, height as u32);
        enc.set_color(png::ColorType::Rgb);
        let mut writer = enc.write_header()?;
        writer.write_image_data(&canvas)?;
        writer.finish()?;
    }
    file.persist_noclobber(&path)?;
    Ok(out)
}

pub(super) fn frame_count(start: f32, end: f32, fps: u32) -> usize {
    let n = (end - start) * fps as f32;
    if (n - n.round()).abs() < 0.0001 {
        n.round().max(1.) as usize
    } else {
        n.ceil().max(1.) as usize
    }
}

// Compact numeric labels stay readable without a platform font.
fn caption(buf: &mut [u8], w: usize, x: usize, y: usize, s: &str, color: [u8; 3]) {
    let glyphs = [
        0x75557u32, 0x26227, 0x71747, 0x71717, 0x55711, 0x74717, 0x74757, 0x71111, 0x75757,
        0x75717, 0x25755, 0x65656, 0x74744,
    ];
    for (i, b) in s.bytes().take(12).enumerate() {
        let code = match b {
            b'0'..=b'9' => glyphs[(b - b'0') as usize],
            b'A' => glyphs[10],
            b'B' => glyphs[11],
            b'F' => glyphs[12],
            _ => 0,
        };
        for v in 0..10 {
            for u in 0..6 {
                if code & (1 << (18 - 4 * (v / 2) - u / 2)) != 0 {
                    let j = ((y + v) * w + x + 4 + i * 9 + u) * 3;
                    buf[j..j + 3].copy_from_slice(&color);
                }
            }
        }
    }
}
