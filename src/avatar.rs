use crate::{core::Project, project_file};
use glam::Vec3;
use std::{path::Path, sync::Arc};

pub(crate) fn create_avatar(p: &mut Project, r15: bool) -> anyhow::Result<()> {
    use crate::ik::ChainSetup;
    let mut tmp = Project::default();
    tmp.replace(crate::export::glb::avatar(r15)?);
    tmp.create_clip(tmp.revision, "Take 1".into(), 1.)?;
    if r15 {
        for side in ["Left", "Right"] {
            for (part, axis) in [("Hand", Vec3::X), ("Foot", Vec3::NEG_X)] {
                let tip_id = tmp
                    .rig()?
                    .nodes
                    .iter()
                    .position(|n| n.name == format!("{side}{part}"))
                    .unwrap();
                tmp.create_ik(
                    tmp.revision,
                    ChainSetup {
                        name: None,
                        tip_id,
                        axis: Some(axis),
                        min_bend_degrees: 0.,
                        max_bend_degrees: 135.,
                    },
                )?;
            }
        }
    }
    let rig = Arc::try_unwrap(tmp.rig.take().unwrap()).ok().unwrap();
    let state = project_file::SavedState {
        rig_name: rig.name.clone(),
        content: tmp.content,
        clip_id: Some(0),
        time_seconds: 0.,
    };
    p.load(rig, Some(state), Path::new(""));
    p.path = None;
    p.dirty = true;
    Ok(())
}
