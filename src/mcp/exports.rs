use anyhow::Result;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    core::SharedProject,
    export::{self, Profile, Request},
};

use super::{arguments, tool};

pub(super) fn definitions() -> Vec<Value> {
    let request = json!({
        "type":"object","additionalProperties":false,
        "required":["profile","clip_ids","frames_per_second","output_directory"],
        "properties":{
            "profile":{"type":"string","enum":["roblox_studio","blender","unreal_engine"]},
            "clip_ids":{"type":"array","minItems":1,"uniqueItems":true,"items":{"type":"integer","minimum":0}},
            "frames_per_second":{"type":"integer","minimum":1,"maximum":240},
            "output_directory":{"type":"string","description":"Existing absolute parent directory for the export bundle"},
            "bundle_name":{"type":"string","description":"Optional new child folder. Existing export bundles are kept as-is."},
            "blender_path":{"type":"string","description":"Absolute path to Blender for FBX profiles. Alternatively set ANIMATIONAPP_BLENDER."}
        }
    });
    let inputs = json!({"revision":{"type":"integer","minimum":0},"request":request});
    vec![
        tool(
            "list_export_profiles",
            "List supported export profiles and whether a local Blender executable is needed.",
            json!({}),
            &[],
        ),
        tool(
            "plan_export",
            "Preview the export files and discover conflicts or missing FBX prerequisites. No files are written.",
            inputs.clone(),
            &["revision", "request"],
        ),
        tool(
            "export_clips",
            "Bake final IK and creature motion to bone animation for the selected clips. Publishes a new bundle with a report after all files are written.",
            inputs,
            &["revision", "request"],
        ),
    ]
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    revision: u64,
    request: Request,
}

pub(super) fn call(project: &SharedProject, name: &str, args: &Value) -> Option<Result<Value>> {
    match name {
        "list_export_profiles" => Some(profiles(args)),
        "plan_export" => Some(request(project, args, false)),
        "export_clips" => Some(request(project, args, true)),
        _ => None,
    }
}

fn profiles(args: &Value) -> Result<Value> {
    arguments::<Empty>(args)?;
    let profiles: Vec<_> = Profile::ALL.into_iter().map(|profile| {
        let (forward, up) = profile.axes();
        json!({"id":profile,"label":profile.label(),"format":if profile.needs_blender() {"FBX"} else {"GLB"},
            "default_frames_per_second":30,"requires_blender_for_writing":profile.needs_blender(),"forward_axis":forward,"up_axis":up})
    }).collect();
    Ok(json!({"profiles":profiles}))
}

fn request(project: &SharedProject, args: &Value, run: bool) -> Result<Value> {
    let args: Args = arguments(args)?;
    let snapshot = {
        let project = project.read().unwrap();
        project.check_revision(args.revision)?;
        if run {
            super::check_preview(&project)?;
        }
        project.export_snapshot()?
    };
    if run {
        Ok(serde_json::to_value(export::run(
            &snapshot,
            &args.request,
        )?)?)
    } else {
        Ok(serde_json::to_value(export::plan(
            &snapshot,
            &args.request,
        )?)?)
    }
}
