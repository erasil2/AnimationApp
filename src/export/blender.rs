use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

use super::{BoneMap, Plan, Profile};

#[derive(Serialize)]
pub struct Job {
    pub input: PathBuf,
    pub output: PathBuf,
    pub frame_end: usize,
    pub effective_fps: f64,
}

#[derive(Serialize)]
struct Manifest<'a> {
    base: &'a Path,
    rig_output: PathBuf,
    backend_result: PathBuf,
    nominal_fps: u32,
    forward: &'a str,
    up: &'a str,
    scale_options: &'a str,
    mesh_smoothing: &'a str,
    metres_per_fbx_unit: f64,
    include_mesh_in_clips: bool,
    expected_bones: Vec<&'a str>,
    jobs: &'a [Job],
}

#[derive(Deserialize, Serialize)]
pub struct Backend {
    pub blender_version: String,
    pub bone_names: BTreeMap<String, String>,
    #[serde(default)]
    pub fbx_versions: BTreeMap<String, u32>,
}

pub fn convert(
    plan: &Plan,
    work: &Path,
    output: &Path,
    base: &Path,
    jobs: Vec<Job>,
    bones: &[BoneMap],
) -> Result<Backend> {
    let blender = plan
        .blender_path
        .as_ref()
        .context("Blender was not configured")?;
    let script = work.join("write_fbx.py");
    let manifest_path = work.join("input.json");
    let is_unreal = plan.profile == Profile::UnrealEngine;
    let manifest = Manifest {
        base,
        rig_output: output.join("rig.fbx"),
        backend_result: work.join("backend.json"),
        nominal_fps: plan.frames_per_second,
        forward: plan.forward_axis,
        up: plan.up_axis,
        scale_options: if is_unreal {
            "FBX_SCALE_NONE"
        } else {
            "FBX_SCALE_UNITS"
        },
        mesh_smoothing: if is_unreal { "FACE" } else { "OFF" },
        metres_per_fbx_unit: if plan.profile == Profile::RobloxStudio {
            0.28
        } else {
            1.0
        },
        include_mesh_in_clips: plan.profile == Profile::RobloxStudio,
        expected_bones: bones.iter().map(|bone| bone.source_name.as_str()).collect(),
        jobs: &jobs,
    };
    fs::write(&script, include_str!("write_fbx.py"))?;
    fs::write(&manifest_path, serde_json::to_vec(&manifest)?)?;
    let log = work.join("blender.log");
    let stdout = fs::File::create(&log)?;
    let stderr = stdout.try_clone()?;
    let mut command = Command::new(blender);
    command
        .args([
            "--background",
            "--factory-startup",
            "--offline-mode",
            "--disable-autoexec",
            "--python-exit-code",
            "1",
            "--python",
        ])
        .arg(&script)
        .arg("--")
        .arg(&manifest_path)
        .current_dir(work)
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(stderr));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut process = command
        .spawn()
        .with_context(|| format!("Cannot launch Blender at {}", blender.display()))?;
    let deadline = Instant::now() + Duration::from_secs(300);
    let exit = loop {
        match process.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(60)),
            other => {
                let _ = process.kill();
                let _ = process.wait();
                other?;
                bail!("Blender export timed out: {}", tail(&log));
            }
        }
    };
    ensure!(
        exit.success(),
        "Blender FBX export failed ({exit}): {}",
        tail(&log)
    );
    let mut backend: Backend = serde_json::from_slice(
        &fs::read(&manifest.backend_result).context("Blender did not return an export report")?,
    )?;
    for path in std::iter::once(&manifest.rig_output).chain(jobs.iter().map(|job| &job.output)) {
        let mut header = [0_u8; 27];
        fs::File::open(path)
            .with_context(|| format!("Blender did not create {}", path.display()))?
            .read_exact(&mut header)?;
        ensure!(
            header.starts_with(b"Kaydara FBX Binary  \0\x1a\0"),
            "{} is not a binary FBX",
            path.display()
        );
        let version = u32::from_le_bytes(header[23..27].try_into()?);
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        backend.fbx_versions.insert(name, version);
    }
    Ok(backend)
}

fn tail(path: &Path) -> String {
    let Ok(mut log) = fs::File::open(path) else {
        return String::new();
    };
    let length = log.metadata().map_or(0, |metadata| metadata.len());
    let _ = log.seek(SeekFrom::Start(length.saturating_sub(2400)));
    let mut bytes = Vec::new();
    let _ = log.read_to_end(&mut bytes);
    String::from_utf8_lossy(&bytes).trim().to_owned()
}
