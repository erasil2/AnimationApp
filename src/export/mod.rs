mod blender;
pub(crate) mod glb;

use std::{
    collections::HashSet,
    env, fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::core::ExportSnapshot;

const UNREAL_IK_PRECISION_SCRIPT: &str = "apply_ik_precision.py";

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Profile {
    #[default]
    RobloxStudio,
    Blender,
    UnrealEngine,
}

impl Profile {
    pub const ALL: [Self; 3] = [Self::RobloxStudio, Self::Blender, Self::UnrealEngine];

    pub fn label(self) -> &'static str {
        match self {
            Self::RobloxStudio => "Roblox Studio",
            Self::Blender => "Blender",
            Self::UnrealEngine => "Unreal Engine",
        }
    }

    pub fn slug(self) -> &'static str {
        match self {
            Self::RobloxStudio => "roblox",
            Self::Blender => "blender",
            Self::UnrealEngine => "unreal",
        }
    }

    pub fn needs_blender(self) -> bool {
        self != Self::Blender
    }

    pub fn axes(self) -> (&'static str, &'static str) {
        match self {
            Self::RobloxStudio => ("Z", "Y"),
            Self::Blender => ("-Z", "Y"),
            Self::UnrealEngine => ("-Y", "Z"),
        }
    }

    fn instructions(self) -> &'static str {
        match self {
            Self::RobloxStudio => {
                "Import the rig FBX using Studio's 3D Importer with File Geometry > Scale Unit set to Studs. Use Z Forward and Y Up for the rig if choosing axes manually. Select the imported rig in Animation Editor and use Import > From File for the matching animation FBX. For a creature, select Custom rig, Imported Rig as the rest pose source, and a scale factor of 1 if Studio offers these options. The clip FBX also includes the skinned rig and can be opened directly in the 3D Importer."
            }
            Self::Blender => {
                "Import the GLB using File > Import > glTF 2.0. Open the imported actions in the Action Editor or NLA Editor."
            }
            Self::UnrealEngine => {
                "Import rig.fbx as a Skeletal Mesh. For each clip, enable Import Only Animations in Interchange and select the skinned creature's Skeleton. In the legacy FBX importer, turn off Import Mesh, enable Import Animations, and select the same Skeleton. Use the exported time range and the clip's sample rate. For baked IK, select the imported Animation Sequences and use File > Execute Python Script to run apply_ik_precision.py from the bundle. Save the sequences after the script assigns Recorder Bone Compression."
            }
        }
    }
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub profile: Profile,
    pub clip_ids: Vec<usize>,
    pub frames_per_second: u32,
    pub output_directory: PathBuf,
    pub bundle_name: Option<String>,
    pub blender_path: Option<PathBuf>,
}

#[derive(Clone, Serialize)]
pub struct ClipPlan {
    pub clip_id: usize,
    pub name: String,
    pub destination: String,
    pub duration_seconds: f32,
    pub samples: usize,
    pub effective_frames_per_second: f64,
}

#[derive(Serialize)]
pub struct Plan {
    pub revision: u64,
    pub profile: Profile,
    pub bundle: PathBuf,
    pub files: Vec<String>,
    pub clips: Vec<ClipPlan>,
    pub frames_per_second: u32,
    pub forward_axis: &'static str,
    pub up_axis: &'static str,
    pub units: &'static str,
    pub root_motion: &'static str,
    pub blender_path: Option<PathBuf>,
    pub issues: Vec<String>,
    pub warnings: Vec<String>,
    pub import_instructions: &'static str,
}

#[derive(Serialize)]
pub struct Report {
    #[serde(flatten)]
    pub plan: Plan,
    pub bone_map: Vec<BoneMap>,
    pub baked: Vec<ClipReport>,
    pub fbx_backend: Option<blender::Backend>,
}

#[derive(Serialize)]
pub struct BoneMap {
    pub node_id: usize,
    pub source_name: String,
    pub source_parent_id: Option<usize>,
    pub export_name: String,
}

#[derive(Serialize)]
pub struct ClipReport {
    pub clip_id: usize,
    pub limited_samples: usize,
    pub animated_nodes: usize,
}

pub fn plan(snapshot: &ExportSnapshot, request: &Request) -> Result<Plan> {
    ensure!(!request.clip_ids.is_empty(), "Select at least one clip");
    ensure!(
        (1..=240).contains(&request.frames_per_second),
        "Bake FPS must be between 1 and 240"
    );
    ensure!(
        request.output_directory.is_absolute(),
        "Choose an absolute export directory"
    );
    let parent = &request.output_directory;
    ensure!(
        parent.is_dir(),
        "Export directory does not exist: {}",
        parent.display()
    );

    let profile = request.profile;
    let stem = Path::new(&snapshot.rig.name)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("rig");
    let default_name = format!("{}-{}", slug(stem), profile.slug());
    let bundle_name = request
        .bundle_name
        .as_deref()
        .filter(|name| !name.trim().is_empty())
        .unwrap_or(&default_name);
    ensure!(
        valid_name(bundle_name),
        "Use a bundle name with letters, digits, hyphens or underscores (up to 80 characters)"
    );
    let bundle = parent.join(bundle_name);

    let mut issues = Vec::new();
    if bundle.symlink_metadata().is_ok() {
        issues.push(format!(
            "Export bundle already exists: {}. Choose another name or directory.",
            bundle.display()
        ));
    }
    let blender_path = if profile.needs_blender() {
        match request.blender_path.as_deref() {
            Some(path) if blender_executable(path) => Some(path.to_path_buf()),
            Some(path) => {
                issues.push(format!(
                    "Select a Blender executable (blender.exe or blender): {}",
                    path.display()
                ));
                None
            }
            None => {
                let path = discover_blender();
                if path.is_none() {
                    issues.push("This FBX profile needs Blender. Choose its executable or set ANIMATIONAPP_BLENDER.".into());
                }
                path
            }
        }
    } else {
        None
    };
    if profile.needs_blender() {
        if !snapshot
            .rig
            .surfaces
            .iter()
            .any(|surface| surface.skin.is_some())
        {
            issues.push(
                "FBX game profiles need a skinned mesh to create the matching rig FBX.".into(),
            );
        }
        let mut names = HashSet::new();
        for node in snapshot.rig.nodes.iter().filter(|node| node.joint) {
            if !names.insert(&node.name) {
                issues.push(format!(
                    "FBX game profiles need unique joint names; duplicate: {}",
                    node.name
                ));
            }
        }
    }

    let mut files = vec![if profile.needs_blender() {
        "rig.fbx".into()
    } else {
        "animation.glb".into()
    }];
    let mut clips = Vec::with_capacity(request.clip_ids.len());
    let mut ids = HashSet::new();
    let fps = f64::from(request.frames_per_second);
    for &id in &request.clip_ids {
        ensure!(ids.insert(id), "Clip {id} was selected more than once");
        let clip = snapshot.clip(id)?;
        let duration = f64::from(clip.duration);
        let ticks = duration * fps;
        let snapped = if (ticks - ticks.round()).abs() < 0.0001 {
            ticks.round()
        } else {
            ticks.ceil()
        };
        let frames = if duration > 0.0 {
            snapped.max(1.0)
        } else {
            0.0
        };
        ensure!(
            frames < 200_000.0,
            "Clip {} has too many sampled frames; lower the bake FPS",
            clip.name
        );
        let samples = frames as usize + 1;
        let node_count =
            glb::animated_nodes(&snapshot.rig, clip.tracks.iter().map(|track| track.node)).len();
        if samples > glb::MAX_NODE_SAMPLES / node_count.max(1) {
            issues.push(format!(
                "Clip {} has too many bone samples. Lower the bake FPS or shorten the clip.",
                clip.name
            ));
        }
        let effective = if profile.needs_blender() && duration > 0.0 {
            frames / duration
        } else {
            fps
        };
        if profile.needs_blender() && effective > fps * 10_000.0 {
            issues.push(format!(
                "Clip {} is too short for FBX time metadata.",
                clip.name
            ));
        }
        let destination = if profile.needs_blender() {
            let name = format!("clip-{:03}-{}.fbx", id, slug(&clip.name));
            files.push(name.clone());
            name
        } else {
            "animation.glb".into()
        };
        clips.push(ClipPlan {
            clip_id: id,
            name: clip.name.clone(),
            destination,
            duration_seconds: clip.duration,
            samples,
            effective_frames_per_second: effective,
        });
    }
    if profile == Profile::UnrealEngine && snapshot.content.chains.iter().any(|chain| chain.enabled)
    {
        files.push(UNREAL_IK_PRECISION_SCRIPT.into());
    }
    files.push("export-report.json".into());
    let mut warnings = Vec::new();
    if snapshot.has_preview {
        warnings.push("The viewport has temporary overrides. Export uses authored animation channels and controllers for this revision.".into());
    }
    if profile.needs_blender()
        && request.frames_per_second != 30
        && profile == Profile::RobloxStudio
    {
        warnings.push("Roblox Studio's editable animation timeline is aligned to 30 FPS.".into());
    }
    if profile.needs_blender() && clips.iter().any(|clip| clip.samples == 1) {
        warnings.push("A zero-length clip exports as a single pose.".into());
    }
    let (forward_axis, up_axis) = profile.axes();
    Ok(Plan {
        revision: snapshot.revision,
        profile,
        bundle,
        files,
        clips,
        frames_per_second: request.frames_per_second,
        forward_axis,
        up_axis,
        units: if profile.needs_blender() {
            match profile {
                Profile::RobloxStudio => "studs (1 stud = 0.28 m)",
                Profile::UnrealEngine => "centimetres (1 source metre = 100 cm)",
                Profile::Blender => unreachable!(),
            }
        } else {
            "metres (glTF)"
        },
        root_motion: "Baked in the original root and ancestor transforms.",
        blender_path,
        issues,
        warnings,
        import_instructions: profile.instructions(),
    })
}

pub fn run(snapshot: &ExportSnapshot, request: &Request) -> Result<Report> {
    let plan = plan(snapshot, request)?;
    ensure!(plan.issues.is_empty(), "{}", plan.issues.join("\n"));
    let parent = plan
        .bundle
        .parent()
        .context("Missing export parent directory")?;
    let staging = tempfile::Builder::new()
        .prefix(".animationapp-export-")
        .tempdir_in(parent)
        .context("Could not stage files in the export directory")?;
    let mut baked = Vec::with_capacity(plan.clips.len());
    let mut backend = None;
    let mut bones: Vec<_> = snapshot
        .rig
        .nodes
        .iter()
        .enumerate()
        .filter(|(_, node)| node.joint)
        .map(|(id, node)| BoneMap {
            node_id: id,
            source_name: node.name.clone(),
            source_parent_id: node.parent,
            export_name: node.name.clone(),
        })
        .collect();

    if plan.profile == Profile::Blender {
        let mut document = glb::Document::scene(snapshot)?;
        let mut animations = Vec::new();
        for clip in &plan.clips {
            let result = document.bake(snapshot, clip, plan.profile, plan.frames_per_second)?;
            baked.push(clip_report(clip, &result));
            animations.push(result.animation);
        }
        fs::write(
            staging.path().join("animation.glb"),
            document.finish(animations)?,
        )?;
    } else {
        let work = tempfile::tempdir().context("Could not create Blender workspace")?;
        let base = work.path().join("rig.glb");
        fs::write(&base, glb::Document::scene(snapshot)?.finish(Vec::new())?)?;
        let mut jobs = Vec::with_capacity(plan.clips.len());
        for clip in &plan.clips {
            let mut document = glb::Document::scene(snapshot)?;
            let result = document.bake(snapshot, clip, plan.profile, plan.frames_per_second)?;
            baked.push(clip_report(clip, &result));
            let input = work.path().join(format!("clip-{}.glb", clip.clip_id));
            fs::write(&input, document.finish(vec![result.animation])?)?;
            jobs.push(blender::Job {
                input,
                output: staging.path().join(&clip.destination),
                frame_end: clip.samples - 1,
                effective_fps: clip.effective_frames_per_second,
            });
        }
        let version = blender::convert(&plan, work.path(), staging.path(), &base, jobs, &bones)?;
        for bone in &mut bones {
            bone.export_name = version
                .bone_names
                .get(&bone.source_name)
                .with_context(|| format!("Blender omitted joint {}", bone.source_name))?
                .clone();
        }
        backend = Some(version);
    }

    if plan
        .files
        .iter()
        .any(|file| file == UNREAL_IK_PRECISION_SCRIPT)
    {
        fs::write(
            staging.path().join(UNREAL_IK_PRECISION_SCRIPT),
            include_str!("apply_ik_precision.py"),
        )?;
    }

    let report = Report {
        plan,
        bone_map: bones,
        baked,
        fbx_backend: backend,
    };
    fs::write(
        staging.path().join("export-report.json"),
        serde_json::to_vec_pretty(&report)?,
    )?;
    ensure!(
        report.plan.bundle.symlink_metadata().is_err(),
        "Export bundle appeared while baking. Choose another name."
    );
    fs::rename(staging.path(), &report.plan.bundle)
        .with_context(|| format!("Could not publish {}", report.plan.bundle.display()))?;
    Ok(report)
}

fn clip_report(clip: &ClipPlan, result: &glb::BakeResult) -> ClipReport {
    ClipReport {
        clip_id: clip.clip_id,
        limited_samples: result.limited_samples,
        animated_nodes: result.animated_nodes,
    }
}

fn slug(label: &str) -> String {
    let value: String = label
        .chars()
        .take(56)
        .map(|ch| {
            if ch.is_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '-'
            }
        })
        .collect();
    let value = value.trim_matches('-');
    if value.is_empty() {
        "asset".into()
    } else {
        value.into()
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().count() <= 80
        && name
            .chars()
            .all(|ch| ch.is_alphanumeric() || ch == '-' || ch == '_')
        && !matches!(
            name.to_ascii_uppercase().as_str(),
            "CON"
                | "PRN"
                | "AUX"
                | "NUL"
                | "COM1"
                | "COM2"
                | "COM3"
                | "COM4"
                | "COM5"
                | "COM6"
                | "COM7"
                | "COM8"
                | "COM9"
                | "LPT1"
                | "LPT2"
                | "LPT3"
                | "LPT4"
                | "LPT5"
                | "LPT6"
                | "LPT7"
                | "LPT8"
                | "LPT9"
        )
}

fn blender_executable(path: &Path) -> bool {
    path.is_absolute()
        && path.is_file()
        && path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.eq_ignore_ascii_case(BLENDER_EXECUTABLE))
}

const BLENDER_EXECUTABLE: &str = if cfg!(windows) {
    "blender.exe"
} else {
    "blender"
};

fn discover_blender() -> Option<PathBuf> {
    let explicit = env::var_os("ANIMATIONAPP_BLENDER").map(PathBuf::from);
    if let Some(path) = explicit.filter(|path| blender_executable(path)) {
        return Some(path);
    }
    if let Some(path) = env::var_os("PATH").and_then(|paths| {
        env::split_paths(&paths)
            .map(|path| path.join(BLENDER_EXECUTABLE))
            .find(|path| blender_executable(path))
    }) {
        return Some(path);
    }
    for var in ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"] {
        let Some(root) = env::var_os(var).map(PathBuf::from) else {
            continue;
        };
        let mut choices: Vec<_> = fs::read_dir(root.join("Blender Foundation"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path().join(BLENDER_EXECUTABLE))
            .collect();
        choices.sort_unstable_by(|a, b| b.cmp(a));
        choices.push(
            root.join("Steam")
                .join("steamapps")
                .join("common")
                .join("Blender")
                .join(BLENDER_EXECUTABLE),
        );
        if let Some(path) = choices.into_iter().find(|path| blender_executable(path)) {
            return Some(path);
        }
    }
    None
}
