mod collisions;
mod creature;
mod exports;
mod studio;
#[cfg(feature = "desktop")]
pub(crate) use studio::finish;
#[cfg(feature = "desktop")]
pub(crate) use studio::inspection;
mod traces;

use std::{
    io::{self, BufRead, Write},
    path::Path,
    sync::Arc,
};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};

use glam::Vec3;

use crate::{
    core::{IkEdit, PoseEdit, Rig, SharedProject},
    ik::{ChainSetup, Goal},
    keys::KeyOperation,
    project_file,
};

const VERSION: &str = "2025-11-25";

pub fn serve(project: Arc<SharedProject>, refresh: impl Fn()) -> io::Result<()> {
    let mut stdout = io::stdout().lock();
    let mut state = State::New;
    let mut session = studio::Session::default();
    for line in io::stdin().lock().lines() {
        let line = line?;
        let response = match serde_json::from_str::<Value>(&line) {
            Ok(message) => dispatch(&project, &mut state, &mut session, message),
            Err(_) => Some(error(Value::Null, -32700, "Invalid JSON")),
        };
        if let Some(response) = response {
            serde_json::to_writer(&mut stdout, &response)?;
            stdout.write_all(b"\n")?;
            stdout.flush()?;
            refresh();
        }
    }
    Ok(())
}

enum State {
    New,
    Waiting,
    Ready,
}

fn dispatch(
    project: &SharedProject,
    state: &mut State,
    session: &mut studio::Session,
    request: Value,
) -> Option<Value> {
    let id = request.get("id").cloned();
    if request["jsonrpc"] != "2.0"
        || !request.get("method").is_some_and(Value::is_string)
        || id
            .as_ref()
            .is_some_and(|id| !id.is_string() && !id.is_i64() && !id.is_u64())
    {
        return Some(error(id.unwrap_or(Value::Null), -32600, "Invalid request"));
    }
    let method = request["method"].as_str().unwrap();
    let Some(id) = id else {
        if method == "notifications/initialized" && matches!(state, State::Waiting) {
            *state = State::Ready;
        }
        return None;
    };
    let result = match method {
        "initialize" if matches!(state, State::New) => {
            let Some(version) = request["params"]["protocolVersion"].as_str() else {
                return Some(error(id, -32602, "protocolVersion is required"));
            };
            let protocol = match version {
                "2025-11-25" | "2025-06-18" | "2025-03-26" | "2024-11-05" => version,
                _ => VERSION,
            };
            *state = State::Waiting;
            json!({
                "protocolVersion": protocol,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": "animationapp", "version": env!("CARGO_PKG_VERSION") }
            })
        }
        "ping" => json!({}),
        _ if !matches!(state, State::Ready) => {
            return Some(error(id, -32002, "Initialize the MCP connection first"));
        }
        "tools/list" => json!({ "tools": tools() }),
        "tools/call" => {
            let params = &request["params"];
            let Some(name) = params["name"].as_str() else {
                return Some(error(id, -32602, "Tool name is required"));
            };
            let empty = json!({});
            match session.invoke(project, name, params.get("arguments").unwrap_or(&empty)) {
                Ok(value) => {
                    json!({ "content": [{ "type": "text", "text": value.to_string() }], "structuredContent": value })
                }
                Err(err) => {
                    json!({ "content": [{ "type": "text", "text": format!("{err:#}") }], "isError": true })
                }
            }
        }
        _ => return Some(error(id, -32601, "Method not found")),
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

fn error(id: Value, code: i32, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": { "type": "object", "properties": properties, "required": required, "additionalProperties": false }
    })
}

fn tools() -> Vec<Value> {
    let natural = json!({ "type": "integer", "minimum": 0 });
    let seconds = json!({ "type": "number", "minimum": 0 });
    let nullable_clip = json!({ "type": ["integer", "null"], "minimum": 0, "description": "Use null for the rest pose." });
    let vector = |size| json!({ "type": "array", "items": {"type": "number"}, "minItems": size, "maxItems": size });
    let mut definitions = vec![
        tool(
            "import_glb",
            "Load a Blender GLB and replace the rig. In a shared window, save unsaved changes first.",
            json!({ "path": { "type": "string", "description": "Absolute path to the embedded .glb file." } }),
            &["path"],
        ),
        tool(
            "get_project",
            "Read current rig metadata, content revision, active clip, and playhead.",
            json!({}),
            &[],
        ),
        tool(
            "get_rig",
            "Read nodes with GLB IDs, parent IDs, local rest transforms, skin joints and inverse bind matrices.",
            json!({}),
            &[],
        ),
        tool(
            "get_pose",
            "Compute local TRS and world matrices in glTF coordinates. Omitted time uses the displayed position; an optional joint list limits output.",
            json!({ "time_seconds": seconds, "node_ids": { "type": "array", "items": natural, "uniqueItems": true } }),
            &[],
        ),
        tool(
            "set_view",
            "Select the clip and seek the shared viewer. For rest pose pass clip_id null and time_seconds 0.",
            json!({ "clip_id": nullable_clip, "time_seconds": seconds }),
            &["clip_id", "time_seconds"],
        ),
        tool(
            "set_pose",
            "Atomically apply temporary joint-local overrides. Supply the content revision from get_project. Rotation is a quaternion in XYZW order.",
            json!({ "revision": natural, "edits": { "type": "array", "minItems": 1, "items": {
                "type": "object",
                "properties": { "node_id": natural, "translation": vector(3), "rotation": vector(4), "scale": vector(3) },
                "required": ["node_id"],
                "anyOf": [{"required": ["translation"]}, {"required": ["rotation"]}, {"required": ["scale"]}],
                "additionalProperties": false
            }}}),
            &["revision", "edits"],
        ),
        tool(
            "clear_pose",
            "Clear all temporary joint-local overrides for this content revision.",
            json!({ "revision": natural }),
            &["revision"],
        ),
    ];
    definitions.extend(editing_tools());
    definitions.extend(studio::definitions());
    definitions.extend(creature::definitions());
    definitions.extend(traces::definitions());
    definitions.extend(collisions::definitions());
    definitions.extend(exports::definitions());
    definitions
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ImportArgs {
    path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PoseArgs {
    time_seconds: Option<f32>,
    node_ids: Option<Vec<usize>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ViewArgs {
    clip_id: Value,
    time_seconds: f32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EditArgs {
    revision: u64,
    edits: Vec<PoseEdit>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RevisionArgs {
    revision: u64,
}

fn arguments<T: DeserializeOwned>(value: &Value) -> Result<T> {
    serde_json::from_value(value.clone()).context("Invalid tool arguments")
}

fn check_preview(project: &crate::core::Project) -> Result<()> {
    ensure!(
        !project.has_window_preview(),
        "The editor has an uncommitted pose preview. Apply or reset it in the window before continuing."
    );
    Ok(())
}

fn write_project(
    shared: &SharedProject,
) -> Result<std::sync::RwLockWriteGuard<'_, crate::core::Project>> {
    let project = shared.write().unwrap();
    check_preview(&project)?;
    Ok(project)
}

fn check_replacement(project: &crate::core::Project) -> Result<()> {
    ensure!(
        project.window_preview.is_none() || !project.dirty,
        "The editor has unsaved changes. Use save_project first or open the file in the window to discard changes."
    );
    Ok(())
}

fn call(project: &SharedProject, name: &str, args: &Value) -> Result<Value> {
    match name {
        "get_collisions" | "set_collisions" | "transform_group" | "check_collisions"
        | "seek_collision" => collisions::run(project, name, args),
        "import_glb" => {
            let args: ImportArgs = arguments(args)?;
            let path = Path::new(&args.path);
            ensure!(path.is_absolute(), "Pass an absolute GLB path");
            let revision = project.read().unwrap().revision;
            let rig = Rig::import(path)?;
            let mut project = write_project(project)?;
            ensure!(
                revision == project.revision,
                "Project changed during import; retry with the current project"
            );
            check_replacement(&project)?;
            project.replace(rig);
            Ok(metadata(&project))
        }
        "get_project" => {
            arguments::<Empty>(args)?;
            Ok(metadata(&project.read().unwrap()))
        }
        "get_rig" => {
            arguments::<Empty>(args)?;
            let project = project.read().unwrap();
            let rig = project.rig()?;
            let nodes: Vec<_> = rig.nodes.iter().enumerate().map(|(id, node)| json!({
                "node_id": id, "name": node.name, "parent_id": node.parent, "joint": node.joint, "local_rest": node.rest,
                "local_rest_matrix_columns": node.matrix.to_cols_array_2d(),
            })).collect();
            let skins: Vec<_> = rig.skins.iter().map(|skin| json!({
                "name": skin.name, "joint_ids": skin.joints,
                "inverse_bind_matrix_columns": skin.inverse_bind.iter().map(|m| m.to_cols_array_2d()).collect::<Vec<_>>(),
            })).collect();
            let surfaces: Vec<_> = rig.surfaces.iter().map(|surface| json!({
                "node_id": surface.node, "skin_id": surface.skin,
                "vertex_count": surface.positions.len(), "triangle_count": surface.triangles.len(),
                "weighted_vertex_count": surface.weights.iter().filter(|vertex| !vertex.is_empty()).count(),
                "base_color": surface.color,
            })).collect();
            Ok(
                json!({ "revision": project.revision, "nodes": nodes, "skins": skins, "surfaces": surfaces }),
            )
        }
        "get_pose" => {
            let args: PoseArgs = arguments(args)?;
            let project = project.read().unwrap();
            let rig = project.rig()?;
            let time = args.time_seconds.unwrap_or(project.time);
            let pose = project.pose(project.clip_id, time)?;
            let ids: Vec<_> = args.node_ids.unwrap_or_else(|| {
                rig.nodes
                    .iter()
                    .enumerate()
                    .filter_map(|(id, node)| node.joint.then_some(id))
                    .collect()
            });
            let mut joints = Vec::with_capacity(ids.len());
            for id in ids {
                let node = rig
                    .nodes
                    .get(id)
                    .filter(|node| node.joint)
                    .with_context(|| format!("Unknown joint {id}"))?;
                let world = pose.world[id];
                joints.push(json!({
                    "node_id": id, "name": node.name, "parent_id": node.parent, "local": pose.local[id], "authored_local": pose.authored[id],
                    "world_translation": world.w_axis.truncate().to_array(), "world_matrix_columns": world.to_cols_array_2d(),
                }));
            }
            Ok(
                json!({ "revision": project.revision, "clip_id": project.clip_id, "time_seconds": time,
                "coordinates": { "up_axis": "Y", "handedness": "right", "length": "metre", "rotation_order": "XYZW", "matrix_layout": "column-major" },
                "joints": joints, "ik": pose.ik, "appendages": pose.appendages }),
            )
        }
        "set_view" => {
            let args: ViewArgs = arguments(args)?;
            let clip = serde_json::from_value(args.clip_id)
                .context("clip_id must be a nonnegative integer or null")?;
            let mut project = write_project(project)?;
            project.set_view(clip, args.time_seconds)?;
            Ok(metadata(&project))
        }
        "set_pose" => {
            let args: EditArgs = arguments(args)?;
            let mut project = write_project(project)?;
            project.set_pose(args.revision, args.edits)?;
            Ok(metadata(&project))
        }
        "clear_pose" => {
            let args: RevisionArgs = arguments(args)?;
            let mut project = write_project(project)?;
            project.clear_pose(args.revision)?;
            Ok(metadata(&project))
        }
        _ => creature::call(project, name, args)
            .or_else(|| traces::call(project, name, args))
            .or_else(|| exports::call(project, name, args))
            .unwrap_or_else(|| edit_call(project, name, args)),
    }
}

fn metadata(project: &crate::core::Project) -> Value {
    let rig = project.rig.as_ref().map(|rig| {
        let clips: Vec<_> = project.content.clips.iter().enumerate().map(|(id, clip)| json!({
            "clip_id": id, "name": clip.name, "duration_seconds": clip.duration,
        })).collect();
        json!({
            "name": rig.name, "joint_count": rig.nodes.iter().filter(|node| node.joint).count(),
            "skin_count": rig.skins.len(), "surface_count": rig.surfaces.len(), "clips": clips, "warnings": rig.warnings,
        })
    });
    json!({
        "revision": project.revision, "rig": rig, "clip_id": project.clip_id,
        "time_seconds": project.time, "duration_seconds": project.duration(),
        "path": project.path, "dirty": project.dirty, "has_window_preview":project.has_window_preview(), "ik_chain_count": project.content.chains.len(), "appendage_count": project.content.appendages.len(), "tracer_count": project.content.tracers.len(),
        "can_undo": project.can_undo(), "can_redo": project.can_redo(), "has_pose_overrides": project.has_pose_overrides(),
    })
}

fn editing_tools() -> Vec<Value> {
    let id = json!({ "type": "integer", "minimum": 0 });
    let time = json!({ "type": "number", "minimum": 0 });
    let angle = json!({ "type": "number", "minimum": 0, "maximum": 180 });
    let path = json!({ "type": "string", "description": "Absolute path to an .animproj file" });
    let vector = |size| json!({ "type": "array", "items": {"type": "number"}, "minItems": size, "maxItems": size });
    vec![
        tool(
            "create_clip",
            "Create and select a blank clip.",
            json!({
                "revision": id, "name": {"type": "string"}, "duration_seconds": time
            }),
            &["revision", "name", "duration_seconds"],
        ),
        tool(
            "list_keys",
            "List the keys of a clip, including imported keys. Filter by node_id to reduce output.",
            json!({
                "clip_id": id, "node_id": id
            }),
            &["clip_id"],
        ),
        tool(
            "edit_keys",
            "Apply or reject a batch as one undo step. Upsert authors joint-local channels. Delete or move works on all channels at a joint/time.",
            json!({
                "revision": id, "clip_id": id, "operations": {"type": "array", "minItems": 1, "items": {"oneOf": [
                    {"type": "object", "additionalProperties": false, "required": ["operation", "time_seconds", "pose"], "properties": {
                        "operation": {"const": "upsert"}, "time_seconds": time, "pose": {"type": "object", "additionalProperties": false,
                        "required": ["node_id"], "properties": {"node_id": id, "translation": vector(3), "rotation": vector(4), "scale": vector(3)},
                        "anyOf": [{"required": ["translation"]}, {"required": ["rotation"]}, {"required": ["scale"]}]}
                    }},
                    {"type": "object", "additionalProperties": false, "required": ["operation", "node_id", "time_seconds"], "properties": {
                        "operation": {"const": "delete"}, "node_id": id, "time_seconds": time
                    }},
                    {"type": "object", "additionalProperties": false, "required": ["operation", "node_id", "time_seconds", "to_seconds"], "properties": {
                        "operation": {"const": "move"}, "node_id": id, "time_seconds": time, "to_seconds": time
                    }}
                ]}}
            }),
            &["revision", "clip_id", "operations"],
        ),
        tool(
            "save_project",
            "Save an editable project with embedded GLB, keys and IK. Replaces an existing project at the supplied path.",
            json!({
                "revision": id, "path": path
            }),
            &["revision", "path"],
        ),
        tool(
            "open_project",
            "Open a self-contained .animproj file. In a shared window, save unsaved changes first.",
            json!({
                "revision": id, "path": path
            }),
            &["revision", "path"],
        ),
        tool(
            "edit_history",
            "Undo or redo one persistent edit in the current session.",
            json!({
                "revision": id, "action": {"type": "string", "enum": ["undo", "redo"]}
            }),
            &["revision", "action"],
        ),
        tool(
            "add_ik_chain",
            "Create two-link IK for a hand or foot. Its parent and grandparent define the two links. Bend is measured from straight. Axis is in the middle joint's rest frame; omit it to infer one.",
            json!({
                "revision": id, "tip_id": id, "name": {"type":"string"}, "axis": vector(3),
                "min_bend_degrees": angle, "max_bend_degrees": angle
            }),
            &["revision", "tip_id", "min_bend_degrees", "max_bend_degrees"],
        ),
        tool(
            "list_ik_chains",
            "List chain IDs, hinge settings, target keys and the evaluated target and pole at the playhead.",
            json!({}),
            &[],
        ),
        tool(
            "edit_ik_chain",
            "Configure or remove a chain, move its world-space target/pole, or delete an IK key. Supply both clip_id and time_seconds to write a target key, or neither to edit the base goal.",
            json!({
                "revision": id, "chain_id": id,
                "edit": {"oneOf": [
                    {"type": "object", "additionalProperties": false, "required": ["action", "axis", "min_bend_degrees", "max_bend_degrees", "enabled"],
                     "properties": {"action": {"const": "configure"}, "axis": vector(3), "min_bend_degrees": angle, "max_bend_degrees": angle, "enabled": {"type": "boolean"}}},
                    {"type": "object", "additionalProperties": false, "required": ["action", "target"], "dependentRequired": {"clip_id":["time_seconds"], "time_seconds":["clip_id"]},
                     "properties": {"action": {"const": "set_goal"}, "target": vector(3), "pole": vector(3), "clip_id": id, "time_seconds": time}},
                    {"type": "object", "additionalProperties": false, "required": ["action", "clip_id", "time_seconds"],
                     "properties": {"action": {"const": "delete_key"}, "clip_id": id, "time_seconds": time}},
                    {"type": "object", "additionalProperties": false, "required": ["action"], "properties": {"action": {"const": "remove"}}}
                ]}
            }),
            &["revision", "chain_id", "edit"],
        ),
    ]
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClipArgs {
    revision: u64,
    name: String,
    duration_seconds: f32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListKeysArgs {
    clip_id: usize,
    node_id: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct KeyArgs {
    revision: u64,
    clip_id: usize,
    operations: Vec<KeyOperation>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileArgs {
    revision: u64,
    path: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum HistoryAction {
    Undo,
    Redo,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HistoryArgs {
    revision: u64,
    action: HistoryAction,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AddChainArgs {
    revision: u64,
    tip_id: usize,
    name: Option<String>,
    axis: Option<Vec3>,
    min_bend_degrees: f32,
    max_bend_degrees: f32,
}

impl From<AddChainArgs> for ChainSetup {
    fn from(args: AddChainArgs) -> Self {
        Self {
            tip_id: args.tip_id,
            name: args.name,
            axis: args.axis,
            min_bend_degrees: args.min_bend_degrees,
            max_bend_degrees: args.max_bend_degrees,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChainArgs {
    revision: u64,
    chain_id: u64,
    edit: ChainAction,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum ChainAction {
    Configure {
        axis: Vec3,
        min_bend_degrees: f32,
        max_bend_degrees: f32,
        enabled: bool,
    },
    SetGoal {
        target: Vec3,
        pole: Option<Vec3>,
        clip_id: Option<usize>,
        time_seconds: Option<f32>,
    },
    DeleteKey {
        clip_id: usize,
        time_seconds: f32,
    },
    Remove,
}

fn edit_call(project: &SharedProject, name: &str, args: &Value) -> Result<Value> {
    match name {
        "list_keys" => {
            let args: ListKeysArgs = arguments(args)?;
            let project = project.read().unwrap();
            Ok(
                json!({ "revision": project.revision, "clip_id": args.clip_id,
                "keys": project.clip(args.clip_id)?.keys(args.node_id) }),
            )
        }
        "list_ik_chains" => {
            arguments::<Empty>(args)?;
            let project = project.read().unwrap();
            project.rig()?;
            let chains: Vec<_> = project
                .content
                .chains
                .iter()
                .map(|chain| {
                    json!({
                        "chain": chain, "current_goal": chain.sample(project.clip_id, project.sample_time()),
                    })
                })
                .collect();
            Ok(json!({ "revision": project.revision, "chains": chains }))
        }
        "open_project" => {
            let args: FileArgs = arguments(args)?;
            let path = Path::new(&args.path);
            ensure!(
                path.is_absolute() && project_file::is_project(path),
                "Pass an absolute .animproj path"
            );
            project.read().unwrap().check_revision(args.revision)?;
            let (rig, saved) = project_file::open(path)?;
            let mut project = write_project(project)?;
            project.check_revision(args.revision)?;
            check_replacement(&project)?;
            project.load(rig, saved, path);
            Ok(metadata(&project))
        }
        _ => {
            let mut project = write_project(project)?;
            match name {
                "create_clip" => {
                    let args: ClipArgs = arguments(args)?;
                    let clip =
                        project.create_clip(args.revision, args.name, args.duration_seconds)?;
                    return Ok(json!({"created_clip_id": clip, "project": metadata(&project)}));
                }
                "edit_keys" => {
                    let args: KeyArgs = arguments(args)?;
                    project.edit_keys(args.revision, args.clip_id, args.operations)?;
                }
                "save_project" => {
                    let args: FileArgs = arguments(args)?;
                    let path = Path::new(&args.path);
                    ensure!(path.is_absolute(), "Pass an absolute .animproj path");
                    project.check_revision(args.revision)?;
                    project.save(path)?;
                }
                "edit_history" => {
                    let args: HistoryArgs = arguments(args)?;
                    project.history(args.revision, matches!(args.action, HistoryAction::Redo))?;
                }
                "add_ik_chain" => {
                    let args: AddChainArgs = arguments(args)?;
                    let chain = project.create_ik(args.revision, args.into())?;
                    return Ok(json!({"created_chain_id": chain, "project": metadata(&project)}));
                }
                "edit_ik_chain" => {
                    let args: ChainArgs = arguments(args)?;
                    project.check_revision(args.revision)?;
                    let edit = match args.edit {
                        ChainAction::Configure {
                            axis,
                            min_bend_degrees,
                            max_bend_degrees,
                            enabled,
                        } => IkEdit::Configure {
                            axis,
                            min_bend_degrees,
                            max_bend_degrees,
                            enabled,
                        },
                        ChainAction::SetGoal {
                            target,
                            pole,
                            clip_id,
                            time_seconds,
                        } => {
                            ensure!(
                                clip_id.is_some() == time_seconds.is_some(),
                                "Pass clip_id and time_seconds together"
                            );
                            let chain = project
                                .content
                                .chains
                                .iter()
                                .find(|chain| chain.id == args.chain_id)
                                .context("Unknown IK chain")?;
                            let at = clip_id.zip(time_seconds);
                            let previous = at
                                .map_or(chain.goal, |(clip, time)| chain.sample(Some(clip), time));
                            IkEdit::SetGoal {
                                at,
                                goal: Goal {
                                    target,
                                    pole: pole.unwrap_or(previous.pole),
                                },
                            }
                        }
                        ChainAction::DeleteKey {
                            clip_id,
                            time_seconds,
                        } => IkEdit::DeleteKey {
                            clip_id,
                            time: time_seconds,
                        },
                        ChainAction::Remove => IkEdit::Remove,
                    };
                    project.edit_ik(args.revision, args.chain_id, edit)?;
                }
                _ => bail!("Unknown tool: {name}"),
            }
            Ok(metadata(&project))
        }
    }
}

#[cfg(all(test, feature = "desktop"))]
mod window_tests {
    use super::*;
    #[test]
    fn replacement_does_not_discard_window_edits() {
        let shared = Arc::new(SharedProject::default());
        let glb = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/demo-rig.glb");
        let other = glb.with_file_name("creature-controls.animproj");
        call(&shared, "import_glb", &json!({"path":glb})).unwrap();
        let rev = {
            let mut p = shared.write().unwrap();
            p.window_preview = Some(std::sync::atomic::AtomicBool::new(false));
            let rev = p.revision;
            p.create_clip(rev, "Manual work".into(), 2.).unwrap();
            p.revision
        };
        for (method, args) in [
            ("import_glb", json!({"path":glb})),
            ("open_project", json!({"path":other,"revision":rev})),
        ] {
            assert!(
                call(&shared, method, &args).is_err(),
                "{method} replaced unsaved changes"
            );
            assert_eq!(shared.read().unwrap().revision, rev);
        }
        shared.read().unwrap().mark_window_preview(true);
        assert_eq!(
            call(&shared, "get_project", &json!({})).unwrap()["has_window_preview"],
            true
        );
        assert!(
            call(
                &shared,
                "set_view",
                &json!({"clip_id":0,"time_seconds":0.5})
            )
            .is_err()
        );
        assert!(
            call(
                &shared,
                "create_clip",
                &json!({"revision":rev,"name":"Unwanted","duration_seconds":1.})
            )
            .is_err()
        );
        assert!(call(&shared, "get_rig", &json!({})).is_ok());
        shared.read().unwrap().mark_window_preview(false);
        let dir = tempfile::tempdir().unwrap();
        call(
            &shared,
            "save_project",
            &json!({"path":dir.path().join("preserved.animproj"),"revision":rev}),
        )
        .unwrap();
        call(
            &shared,
            "open_project",
            &json!({"path":other,"revision":rev}),
        )
        .unwrap();
        assert!(!shared.read().unwrap().content.appendages.is_empty());
    }
}
