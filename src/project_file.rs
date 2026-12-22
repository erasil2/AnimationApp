use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use crate::{
    core::{EditState, Project, Rig},
    import,
};

const MAGIC: &[u8; 8] = b"ANIMAPP1";

#[derive(Serialize)]
struct Snapshot<'a> {
    rig_name: &'a str,
    content: &'a EditState,
    clip_id: Option<usize>,
    time_seconds: f32,
}

#[derive(Deserialize)]
pub struct SavedState {
    pub rig_name: String,
    pub content: EditState,
    pub clip_id: Option<usize>,
    pub time_seconds: f32,
}

pub fn is_project(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("animproj"))
}

pub fn open(path: &Path) -> Result<(Rig, Option<SavedState>)> {
    if !is_project(path) {
        return Rig::import(path).map(|rig| (rig, None));
    }
    let bytes = fs::read(path).with_context(|| format!("Cannot read {}", path.display()))?;
    ensure!(
        bytes.starts_with(MAGIC),
        "Unsupported AnimationApp project format"
    );
    let length_bytes = bytes.get(8..16).context("Truncated project header")?;
    let length = usize::try_from(u64::from_le_bytes(length_bytes.try_into()?))?;
    let end = 16_usize
        .checked_add(length)
        .context("Invalid project size")?;
    let json = bytes.get(16..end).context("Truncated project data")?;
    let data: SavedState = serde_json::from_slice(json).context("Invalid project data")?;
    let rig = import::load_bytes(data.rig_name.clone(), bytes[end..].to_vec())?;
    data.content.validate(&rig)?;
    let max_time = match data.clip_id {
        Some(clip) => {
            data.content
                .clips
                .get(clip)
                .context("Invalid active clip")?
                .duration
        }
        None => 0.0,
    };
    ensure!(
        (0.0..=max_time).contains(&data.time_seconds),
        "Invalid saved playhead"
    );
    Ok((rig, Some(data)))
}

pub fn save(project: &Project, path: &Path) -> Result<PathBuf> {
    store(project, path, false)
}

pub fn checkpoint(project: &Project, path: &Path) -> Result<PathBuf> {
    store(project, path, true)
}

fn store(project: &Project, path: &Path, exclusive: bool) -> Result<PathBuf> {
    ensure!(
        is_project(path),
        "Use the .animproj extension for editable projects"
    );
    let rig = project.rig()?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let parent = parent
        .canonicalize()
        .with_context(|| format!("Cannot access {}", parent.display()))?;
    let path = parent.join(path.file_name().context("Missing project filename")?);
    let data = serde_json::to_vec(&Snapshot {
        rig_name: &rig.name,
        content: &project.content,
        clip_id: project.clip_id,
        time_seconds: project.time,
    })?;
    let mut file = NamedTempFile::new_in(parent).context("Cannot create project file")?;
    file.write_all(MAGIC)?;
    file.write_all(&(data.len() as u64).to_le_bytes())?;
    file.write_all(&data)?;
    file.write_all(&rig.source_glb)?;
    file.as_file().sync_all()?;
    if exclusive {
        file.persist_noclobber(&path)
            .with_context(|| format!("Checkpoint requires a new file: {}", path.display()))?;
    } else {
        file.persist(&path)
            .with_context(|| format!("Cannot replace {}", path.display()))?;
    }
    Ok(path)
}
