use anyhow::Result;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    appendage::{Edit, Preset},
    core::SharedProject,
};

use super::{arguments, metadata, tool};

pub(super) fn definitions() -> Vec<Value> {
    let id = json!({"type":"integer","minimum":0});
    let time = json!({"type":"number","minimum":0});
    let vector = json!({"type":"array","items":{"type":"number"},"minItems":3,"maxItems":3});
    let angle = json!({"type":"number","minimum":0,"maximum":180});
    let signed_angle = json!({"type":"number","minimum":-180,"maximum":180});
    let object = |properties: Value, required: &[&str]| json!({"type":"object","additionalProperties":false,"properties":properties,"required":required});
    let hinge = object(
        json!({"axis":vector,"closed_degrees":signed_angle,"open_degrees":signed_angle}),
        &["axis", "closed_degrees", "open_degrees"],
    );
    let preset = json!({"oneOf":[
        object(json!({"kind":{"const":"tentacle"},"root_id":id,"tip_id":id,"max_joint_bend_degrees":angle}),
            &["kind","root_id","tip_id","max_joint_bend_degrees"]),
        object(json!({"kind":{"const":"tail"},"root_id":id,"tip_id":id,"axis":vector,"max_bend_degrees":angle}),
            &["kind","root_id","tip_id","axis","max_bend_degrees"]),
        object(json!({"kind":{"const":"claw"},"left_id":id,"right_id":id,"left":hinge,"right":hinge}),
            &["kind","left_id","right_id","left","right"])
    ]});
    let values = json!({"oneOf":[
        object(json!({"kind":{"const":"tentacle"},"target":vector,"guide":vector}), &["kind","target","guide"]),
        object(json!({"kind":{"const":"tail"},"bend_degrees":signed_angle}), &["kind","bend_degrees"]),
        object(json!({"kind":{"const":"claw"},"opening":{"type":"number","minimum":0,"maximum":1}}), &["kind","opening"])
    ]});
    let edit = json!({"oneOf":[
        object(json!({"operation":{"const":"set"},"values":values}), &["operation","values"]),
        object(json!({"operation":{"const":"upsert_key"},"clip_id":id,"time_seconds":time,"values":values}),
            &["operation","clip_id","time_seconds","values"]),
        object(json!({"operation":{"const":"move_key"},"clip_id":id,"time_seconds":time,"to_seconds":time}),
            &["operation","clip_id","time_seconds","to_seconds"]),
        object(json!({"operation":{"const":"delete_key"},"clip_id":id,"time_seconds":time}), &["operation","clip_id","time_seconds"]),
        object(json!({"operation":{"const":"configure"},"preset":preset,"enabled":{"type":"boolean"}}), &["operation","preset","enabled"]),
        object(json!({"operation":{"const":"remove"}}), &["operation"])
    ]});
    vec![
        tool(
            "create_appendage",
            "Bind a tentacle, tail, or claw controller to the rig. Use get_rig for joint IDs. Tail and tentacle joints must form a continuous chain; claw branches must be siblings.",
            json!({"revision":id,"name":{"type":"string"},"preset":preset}),
            &["revision", "name", "preset"],
        ),
        tool(
            "list_appendages",
            "Read creature controller IDs, bindings, base values, saved target keys and the interpolated values at the current playhead.",
            json!({"controller_id":id}),
            &[],
        ),
        tool(
            "edit_appendage",
            "Change a controller or author its keys. Tentacle positions are world metres; tail uses signed degrees; claw opening is normalized from closed 0 to open 1.",
            json!({"revision":id,"controller_id":id,"edit":edit}),
            &["revision", "controller_id", "edit"],
        ),
        tool(
            "edit_appendages",
            "Apply a batch of changes to creature controllers or their keys as one undo step. If a change fails, the batch is rejected.",
            json!({"revision":id,"operations":{"type":"array","minItems":1,
                "items":object(json!({"controller_id":id,"edit":edit}), &["controller_id","edit"])}}),
            &["revision", "operations"],
        ),
    ]
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateArgs {
    revision: u64,
    name: String,
    preset: Preset,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListArgs {
    controller_id: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EditArgs {
    revision: u64,
    controller_id: u64,
    edit: Edit,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Operation {
    controller_id: u64,
    edit: Edit,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BatchArgs {
    revision: u64,
    operations: Vec<Operation>,
}

pub(super) fn call(project: &SharedProject, name: &str, args: &Value) -> Option<Result<Value>> {
    let result = match name {
        "create_appendage" => create(project, args),
        "list_appendages" => list(project, args),
        "edit_appendage" => edit(project, args),
        "edit_appendages" => batch(project, args),
        _ => return None,
    };
    Some(result)
}

fn create(project: &SharedProject, args: &Value) -> Result<Value> {
    let args: CreateArgs = arguments(args)?;
    let mut project = super::write_project(project)?;
    let id = project.create_appendage(args.revision, args.name, args.preset)?;
    Ok(json!({"created_controller_id": id, "project": metadata(&project)}))
}

fn list(project: &SharedProject, args: &Value) -> Result<Value> {
    let args: ListArgs = arguments(args)?;
    let project = project.read().unwrap();
    project.rig()?;
    let controllers: Vec<_> = project.content.appendages.iter()
        .filter(|controller| args.controller_id.is_none_or(|id| controller.id == id))
        .map(|controller| json!({"controller":controller,"current_values":controller.sample(project.clip_id, project.sample_time())}))
        .collect();
    Ok(json!({"revision":project.revision,"controllers":controllers}))
}

fn edit(project: &SharedProject, args: &Value) -> Result<Value> {
    let args: EditArgs = arguments(args)?;
    let mut project = super::write_project(project)?;
    project.edit_appendage(args.revision, args.controller_id, args.edit)?;
    Ok(metadata(&project))
}

fn batch(project: &SharedProject, args: &Value) -> Result<Value> {
    let args: BatchArgs = arguments(args)?;
    let mut project = super::write_project(project)?;
    project.edit_appendages(
        args.revision,
        args.operations
            .into_iter()
            .map(|operation| (operation.controller_id, operation.edit))
            .collect(),
    )?;
    Ok(metadata(&project))
}
