use super::*;
use crate::{
    appendage,
    capture::{Frame, Take},
    core::{Preview, Project},
    motion::{Curve, Span},
    props::{Mount, Prop},
};
use glam::Quat;
use std::time::Instant;

pub(crate) mod finish;
mod graph;
pub(crate) mod inspection;
mod mechanics;
mod production;
mod render;

fn array(item: Value) -> Value {
    json!({"type":"array","items":item})
}
fn tuple(n: usize, item: Value) -> Value {
    json!({"type":"array","items":item,"minItems":n,"maxItems":n})
}
fn object(fields: Value, required: &[&str]) -> Value {
    json!({"type":"object","properties":fields,"additionalProperties":false,"required":required})
}
pub(super) fn definitions() -> Vec<Value> {
    let int = json!({"type":"integer","minimum":0});
    let num = json!({"type":"number"});
    let sec = json!({"type":"number","minimum":0});
    let string = json!({"type":"string"});
    let flag = json!({"type":"boolean"});
    let vec3 = tuple(3, num.clone());
    let limits = tuple(3, tuple(2, num.clone()));
    let fps = json!({"type":"integer","minimum":1,"maximum":240,"default":30});
    let axis = json!({"enum":["X","Y","Z"]});
    let mut tools = vec![];
    let mut add = |name: &str, desc: &str, mut fields: Value, req: &[&str]| {
        let mut required = vec!["revision"];
        required.extend_from_slice(req);
        fields["revision"] = int.clone();
        tools.push(tool(name, desc, fields, &required));
    };
    add(
        "create_avatar",
        "Create a new R6 or R15 take. R15 includes four IK chains. Save dirty work before replacing.",
        json!({"rig":{"enum":["R6","R15"]},"duration_seconds":sec}),
        &["rig"],
    );
    add(
        "get_joint_rules",
        "Read local frames, hinge axes, angular limits and shoulder/hip limits.",
        json!({"node_id":int}),
        &[],
    );
    add(
        "set_joint_rule",
        "Configure a joint. Rotate local frame around turn_axis by signed steps of 45 degrees. hinge selects X/Y/Z or free. bounds_deg is XYZ [[min,max],...].",
        json!({"node_id":int,"enabled":flag,"turn_axis":axis,"steps":{"type":"integer"},"hinge":{"enum":["X","Y","Z","free"]},"axes":tuple(3,flag.clone()),"bounds_deg":limits}),
        &["node_id"],
    );
    add(
        "set_root_limits",
        "Set XYZ local shoulder or hip bounds in degrees. Pass null to remove.",
        json!({"chain_id":int,"bounds_deg":{"anyOf":[limits,{"type":"null"}]}}),
        &["chain_id", "bounds_deg"],
    );
    add(
        "set_ik_bend",
        "Set elbow/knee angle in degrees by moving the IK goal and pole. Key at playhead.",
        json!({"chain_id":int,"degrees":num}),
        &["chain_id", "degrees"],
    );
    let edits = array(object(
        json!({"node_id":int,"translation":vec3,"rotation":tuple(4,num.clone()),"scale":vec3}),
        &["node_id"],
    ));
    let goals = array(object(
        json!({"chain_id":int,"target":vec3,"pole":vec3}),
        &["chain_id", "target"],
    ));
    let controls = array(object(
        json!({"controller_id":int,"values":{"type":"object","description":"Tentacle, tail or claw values as in edit_appendage"}}),
        &["controller_id", "values"],
    ));
    let mut shot = json!({"edits":edits,"goals":goals,"controls":controls});
    add(
        "store_pose",
        "Key the entire current pose, including temporary overrides, optional local edits and absolute IK targets (metres). No advance.",
        shot.clone(),
        &[],
    );
    shot["fps"] = fps.clone();
    add(
        "shoot_frame",
        "Capture or replace the whole pose at the playhead. Set Hold to next frame and advance. Use set_view for retakes.",
        shot,
        &[],
    );
    add(
        "copy_pose",
        "Copy the full pose into the session clipboard without editing keys.",
        json!({}),
        &[],
    );
    add(
        "paste_pose",
        "Key the copied pose at the playhead. Optionally reflect left/right.",
        json!({"mirror":flag}),
        &[],
    );
    add(
        "mirror_pose",
        "Reflect the current full pose left/right at the playhead and key it.",
        json!({}),
        &[],
    );
    add(
        "get_timeline",
        "Return active clip's key times, neighboring pose times, transitions and frame numbers.",
        json!({"fps":fps}),
        &[],
    );
    let range = json!({"from_seconds":sec,"to_seconds":sec,"fps":fps,"passes":{"type":"integer","minimum":1,"maximum":6},"node_ids":array(int.clone()),"keys_only":flag});
    let mut preview = range.clone();
    preview["mode"] = json!({"enum":["play","smooth","hold","original","denoise"]});
    preview["loops"] = json!({"type":"integer","minimum":1,"maximum":10});
    add(
        "preview_range",
        "Dry run playback or changes on active clip, including subframe collisions. Up to 600 samples total. Omit node_ids for IK and props only.",
        preview,
        &["mode"],
    );
    let mut apply = range.clone();
    apply["mode"] = json!({"enum":["smooth","hold","original","denoise"]});
    add(
        "apply_range",
        "Commit one range operation. Use preview_range first. Undo via edit_history.",
        apply,
        &["mode"],
    );
    add(
        "start_recording",
        "Arm a non-destructive real-time take on the active clip. Clock starts on first record_sample. Optional passes filters on stop.",
        json!({"from_seconds":sec,"to_seconds":sec,"fps":fps,"passes":{"type":"integer","minimum":0,"maximum":6}}),
        &[],
    );
    add(
        "record_sample",
        "Sample the live take. Optional monotonic elapsed_seconds from take start instead of wall clock. Returns solved IK. Stop to commit.",
        json!({"elapsed_seconds":sec,"edits":edits,"goals":goals,"controls":controls}),
        &[],
    );
    add(
        "stop_recording",
        "Commit recorded interval as one undoable edit, up to the last sample.",
        json!({}),
        &[],
    );
    add(
        "cancel_recording",
        "Discard uncommitted samples without changing any keys.",
        json!({}),
        &[],
    );
    add(
        "get_recording",
        "Read armed state, cursor and end of take.",
        json!({}),
        &[],
    );
    let mount = json!({"oneOf":[object(json!({"node_id":int}),&["node_id"]),object(json!({"surface":int,"triangle":int,"weights":vec3}),&["surface","triangle","weights"])]});
    let mut asset = json!({"name":string,"mount":mount,"offset_m":vec3,"degrees":vec3,"scale":{"type":"number","exclusiveMinimum":0}});
    asset["prop_id"] = int.clone();
    add(
        "edit_prop",
        "Rename, reattach or adjust a prop. Use current zero-based prop_id from list_props.",
        asset.clone(),
        &["prop_id"],
    );
    asset.as_object_mut().unwrap().remove("prop_id");
    asset["source"] = json!({"enum":["sword","glb"]});
    asset["path"] = string.clone();
    add(
        "add_prop",
        "Attach a built-in sword or an absolute-path static GLB to a node or barycentric surface point.",
        asset,
        &["source", "mount"],
    );
    add(
        "remove_prop",
        "Remove prop. Remaining indices may change.",
        json!({"prop_id":int}),
        &["prop_id"],
    );
    add(
        "list_props",
        "Read mounts, offsets and evaluated world matrices for all attached props.",
        json!({"time_seconds":sec}),
        &[],
    );
    add(
        "get_surface",
        "Read paginated deformed triangle vertices for picking a surface mount.",
        json!({"surface":int,"start":int,"count":{"type":"integer","minimum":1,"maximum":256}}),
        &["surface"],
    );
    add(
        "render_preview",
        "Render headless PNG at playhead or time_seconds. New absolute .png path required. Optional skeleton and neighboring poses.",
        json!({"path":string,"time_seconds":sec,"view":{"enum":["front","side","top","3d"]},"bones":flag,"hitboxes":flag,"balance":flag,"ghosts":flag,"axis_node":int,"trace_node":int,"from_seconds":sec,"to_seconds":sec,"mode":{"enum":["play","smooth","original","hold","denoise"]},"fps":fps,"passes":{"type":"integer","minimum":1,"maximum":6},"size":{"type":"integer","minimum":128,"maximum":1536},"focus_node":int,"zoom":{"type":"number","minimum":0.1,"maximum":20}}),
        &["path"],
    );
    let range = json!({"from_seconds":sec,"to_seconds":sec,"fps":fps});
    let mut visual = range.clone();
    visual["path"] = string.clone();
    visual["view"] = json!({"enum":["front","side","top","3d"]});
    visual["size"] = json!({"type":"integer","minimum":128,"maximum":1024});
    visual["bones"] = flag.clone();
    visual["hitboxes"] = flag.clone();
    visual["balance"] = flag.clone();
    add(
        "create_checkpoint",
        "Write a new standalone .animproj snapshot, keeping working path, dirty state and undo. Restore via open_project.",
        json!({"path":string}),
        &["path"],
    );
    add(
        "render_animation_video",
        "Stream a fixed-camera MJPEG .avi at fps over [from,to). New absolute path.",
        visual.clone(),
        &["path"],
    );
    visual["samples"] = json!({"type":"integer","minimum":2,"maximum":24,"default":8});
    add(
        "render_motion_sheet",
        "PNG contact sheet with frame labels and inclusive sample times. New absolute path.",
        visual.clone(),
        &["path"],
    );
    visual["baseline_path"] = string.clone();
    add(
        "compare_animation_versions",
        "Compare active clip against a saved checkpoint on the same rig at normalized times. PNG pairs A baseline, B current and per-joint changes.",
        visual,
        &["path", "baseline_path"],
    );
    let mut audit = range;
    audit["looped"] = flag.clone();
    audit["planted_nodes"] = array(int.clone());
    for key in [
        "max_speed_m_s",
        "max_turn_deg_s",
        "drift_m",
        "ik_tolerance_m",
    ] {
        audit[key] = json!({"type":"number","exclusiveMinimum":0});
    }
    add(
        "analyze_animation",
        "Time-coded collision, joint, IK, speed, jitter, optional plant and loop diagnostics on the active clip. Thresholds are review hints.",
        audit,
        &[],
    );
    add(
        "get_body_mechanics",
        "Read active clip full-body controls, mass model, available IK tips and evaluated COM, support polygon and contact errors (metres).",
        json!({"time_seconds":sec}),
        &[],
    );
    add(
        "set_full_body_ik",
        "Enable or disable clip-level coupled IK. Optional pelvis and descendant spine (null disables spine). Pelvis travel in metres.",
        json!({"enabled":flag,"pelvis_id":int,"spine_id":{"anyOf":[int,{"type":"null"}]},"travel_m":sec,"lean_deg":sec}),
        &["enabled"],
    );
    add(
        "set_body_mass",
        "Set kg for one joint or prop for the entire project. Prop center in local mesh metres before scale.",
        json!({"node_id":int,"prop_id":int,"mass_kg":sec,"center_local_m":vec3}),
        &["mass_kg"],
    );
    add(
        "set_body_contact",
        "Pin an IK tip on [from,to] with optional ramps outside the interval. support=true anchors the sole, otherwise the joint pivot. World point defaults to current position at from. Remove by node and from.",
        json!({"node_id":int,"from_seconds":sec,"to_seconds":sec,"ramp_seconds":sec,"point_m":vec3,"normal":vec3,"project_to_plane":flag,"support":flag,"lock_rotation":flag,"remove":flag}),
        &["node_id", "from_seconds"],
    );
    add(
        "set_weight_shift",
        "Author a COM key using world XZ or two planted node IDs and fraction toward the second anchor. Remove by time.",
        json!({"time_seconds":sec,"target_xz_m":tuple(2,num.clone()),"supports":tuple(2,int.clone()),"fraction":{"type":"number","minimum":0,"maximum":1},"remove":flag}),
        &["time_seconds"],
    );
    add(
        "analyze_balance",
        "Check COM targets, planted contacts and support margins over the clip. include_samples for up to 600 samples.",
        json!({"fps":fps,"from_seconds":sec,"to_seconds":sec,"include_samples":flag}),
        &[],
    );
    let channel = json!({"enum":["translation","rotation","ik_target","ik_pole"]});
    let component = json!({"type":"integer","minimum":0,"maximum":2});
    let handle = tuple(2, num.clone());
    let key = object(
        json!({"time_seconds":sec,"value":num,"mode":{"enum":["linear","hold","ease_in","ease_out","smooth","bezier"]},"handles":tuple(2,handle.clone())}),
        &["time_seconds", "value"],
    );
    let curve = object(
        json!({"node_id":int,"channel":channel,"axis":component,"bounded":flag,"keys":array(key)}),
        &["node_id", "channel", "axis", "keys"],
    );
    add(
        "get_animation_graph",
        "List active clip layers in evaluation order and optionally read raw base keys for one axis (0=X, 1=Y, 2=Z). Metres or XYZ degrees.",
        json!({"node_id":int,"channel":channel,"axis":component}),
        &[],
    );
    add(
        "edit_animation_layer",
        "Omit layer_id to create. Otherwise patch, reorder at zero-based index, duplicate muted or remove. Empty mask includes all joints.",
        json!({"layer_id":int,"name":string,"index":int,"weight":{"type":"number","minimum":0,"maximum":1},"blend":{"enum":["additive","override"]},"muted":flag,"solo":flag,"locked":flag,"mask":array(int.clone()),"remove":flag,"duplicate":flag}),
        &[],
    );
    add(
        "set_graph_curves",
        "Atomically replace selected layer curves. Empty keys removes that curve. Outgoing Bezier handles are [[x1,y1],[x2,y2]] with 0<=x1<=x2<=1, absolute Y. bounded only affects the keyed interval.",
        json!({"layer_id":int,"curves":array(curve)}),
        &["layer_id", "curves"],
    );
    add(
        "set_motion_arc",
        "Generate bounded editable XYZ Bezier curves for an IK tip. bend_m is world midpoint offset at curve parameter 0.5. Use replace only to replace existing target curves.",
        json!({"layer_id":int,"node_id":int,"from_seconds":sec,"to_seconds":sec,"bend_m":vec3,"handles_x":handle,"replace":flag}),
        &[
            "layer_id",
            "node_id",
            "from_seconds",
            "to_seconds",
            "bend_m",
        ],
    );
    add(
        "sample_motion_graph",
        "Sample solved world motion with velocity, acceleration, turn rate and IK target. Up to 2001 samples, endpoints included.",
        json!({"node_id":int,"fps":fps,"from_seconds":sec,"to_seconds":sec}),
        &["node_id"],
    );
    add(
        "bake_animation_layers",
        "Write active solved clip to a NEW absolute .animproj with FK keys and props. No procedural layers or IK in the copy.",
        json!({"path":string,"fps":fps}),
        &["path"],
    );
    let mut dynamics = json!({"driver_id":int,"node_ids":array(int.clone()),"channel":{"enum":["rotation","ik_target"]},"axes":vec3,"from_seconds":sec,"to_seconds":sec,"fps":fps,
        "delay_ms":sec,"stagger_ms":sec,"frequency_hz":num,"damping":num,"inertia":num,"falloff":num,"limit":num,"release_seconds":sec,"follow_through":num,"fade_ms":sec});
    dynamics["fps"]["default"] = json!(60);
    add(
        "preview_secondary_motion",
        "Read-only secondary motion offsets in XYZ degrees (rotation) or world metres (ik_target). Ordered node_ids control stagger and falloff. Omit to target the driver. Axis gains [-1,1], damping ratio [0,2], inertia and follow_through [0,2].",
        dynamics.clone(),
        &["driver_id"],
    );
    dynamics["name"] = string.clone();
    add(
        "apply_secondary_motion",
        "Run the same delay, spring and damped follow-through as preview_secondary_motion. Write a new bounded additive graph layer in one undo step. Use identical parameters and revision.",
        dynamics,
        &["driver_id"],
    );
    let marker = object(
        json!({"name":string,"time_seconds":sec}),
        &["name", "time_seconds"],
    );
    let maybe_id = json!({"type":["integer","null"],"minimum":0});
    let target = object(
        json!({"name":string,"node_id":maybe_id,"center_m":vec3,"radius_m":sec}),
        &["name", "center_m", "radius_m"],
    );
    let attack = object(
        json!({"start":sec,"active_start":sec,"active_end":sec,"extra_windows":array(tuple(2,sec.clone())),"markers_only":flag,"end":sec,"prop_id":maybe_id,"guard_m":vec3,"tip_m":vec3,"radius_m":sec,"events":array(marker),"targets":array(target)}),
        &[
            "start",
            "active_start",
            "active_end",
            "end",
            "guard_m",
            "tip_m",
            "radius_m",
            "events",
            "targets",
        ],
    );
    add(
        "get_combat_track",
        "Read phases and events, or a preset when absent. Optional range returns events in (from_seconds,to_seconds], including zero at clip start.",
        json!({"from_seconds":sec,"to_seconds":sec}),
        &[],
    );
    add(
        "set_combat_track",
        "Replace active clip combat track atomically or remove:true. All times in seconds. Guard and tip are prop-local, targets world or joint-local.",
        json!({"attack":attack,"remove":flag}),
        &[],
    );
    add(
        "analyze_weapon_sweep",
        "Trace grip, guard and tip. Test swept blade against target spheres in the active window. Optional unsaved attack. Minimum 120 Hz.",
        json!({"attack":attack,"fps":fps}),
        &[],
    );
    let gate = json!({"type":["array","null"],"items":sec,"minItems":2,"maxItems":2});
    let part = object(
        json!({"label":string,"clip_id":int,"from_seconds":sec,"to_seconds":sec,"speed":num,"blend_seconds":sec,"combo":gate,"cancel":gate,"travel_m":vec3}),
        &[
            "label",
            "clip_id",
            "from_seconds",
            "to_seconds",
            "speed",
            "blend_seconds",
        ],
    );
    let plan = object(
        json!({"name":string,"fps":fps,"root_id":int,"root_mode":{"enum":["keep","extract","in_place"]},"loop_seconds":sec,"parts":array(part)}),
        &[
            "name",
            "fps",
            "root_id",
            "root_mode",
            "loop_seconds",
            "parts",
        ],
    );
    add(
        "get_montage",
        "Read saved sections and gates at time_seconds or an editable starter plan for the active clip. Saved source clip IDs refer to the original project.",
        json!({"time_seconds":sec}),
        &[],
    );
    add(
        "preview_montage",
        "Simulate a solved montage without writing. Windows use source seconds, blends use destination seconds. Returns events, root and hit windows, seam error and optional hit checks.",
        json!({"plan":plan,"check_hits":flag}),
        &["plan"],
    );
    add(
        "build_montage",
        "Bake a montage with gameplay windows into a NEW absolute .animproj file. Source revision stays unchanged.",
        json!({"plan":plan,"path":string,"check_hits":flag}),
        &["plan", "path"],
    );
    add(
        "sample_root_motion",
        "Return XZ and Y yaw relative to the first key, in root parent axes. Defaults to the saved montage trajectory, use live:true to measure actual FK/IK.",
        json!({"node_id":int,"fps":fps,"live":flag}),
        &[],
    );
    add(
        "evaluate_combo",
        "Query a saved section's combo or cancel gate at a time. Combo inputs may be buffered by up to 500 ms.",
        json!({"section":int,"time_seconds":sec,"kind":{"enum":["combo","cancel"]},"buffer_ms":sec}),
        &["section", "time_seconds", "kind"],
    );
    add(
        "list_library_poses",
        "Read names in the project pose library.",
        json!({}),
        &[],
    );
    add(
        "edit_library_pose",
        "Capture authored channels or key a stored pose at the playhead. Apply supports weight and mirror. Rename or remove by name.",
        json!({"action":{"enum":["capture","apply","rename","remove"]},"name":string,"new_name":string,"weight":num,"mirror":flag}),
        &["action", "name"],
    );
    let transfer = json!({"target":string,"mirror":flag,"mapping":array(tuple(2,int.clone())),"speed":num,"amplitude":num,"travel_scale":num,"fps":fps,"copy_props":flag});
    add(
        "get_retarget_map",
        "Resolve source and target joints. Target is current, R6, R15, or absolute GLB/project. Manual pairs [source,target] override auto matching.",
        transfer.clone(),
        &[],
    );
    let mut variant = transfer;
    variant["path"] = string.clone();
    variant["check_hits"] = flag.clone();
    add(
        "retarget_animation",
        "Retarget, mirror or vary solved motion. Omit path to preview, provide a new absolute .animproj path to save. Optional check_hits runs the sweep on the result.",
        variant,
        &[],
    );
    let key = object(
        json!({"time_seconds":sec,"center_m":vec3,"yaw_deg":num,"pitch_deg":num,"roll_deg":num,"height_m":num,"cut":flag}),
        &[
            "time_seconds",
            "center_m",
            "yaw_deg",
            "pitch_deg",
            "roll_deg",
            "height_m",
            "cut",
        ],
    );
    let accent = object(
        json!({"time_seconds":sec,"before_seconds":sec,"after_seconds":sec,"speed":num,"freeze_seconds":sec,"shake_m":sec,"shake_seconds":sec}),
        &[
            "time_seconds",
            "before_seconds",
            "after_seconds",
            "speed",
            "freeze_seconds",
            "shake_m",
            "shake_seconds",
        ],
    );
    let reel = object(
        json!({"keys":array(key),"accents":array(accent),"trail_seconds":sec}),
        &["keys", "accents", "trail_seconds"],
    );
    add(
        "get_cinematic",
        "Read active camera track or generate an Impact-based proposal, without editing.",
        json!({"display_seconds":sec}),
        &[],
    );
    add(
        "set_cinematic",
        "Replace the camera track using reel, preset:true, or remove:true. Source clip and events unchanged.",
        json!({"reel":reel,"preset":flag,"remove":flag}),
        &[],
    );
    add(
        "sample_cinematic",
        "Sample presentation seconds, source time, cut, shake and freeze state. Optionally preview an unsaved reel.",
        json!({"reel":reel,"fps":fps,"display_seconds":sec}),
        &[],
    );
    add(
        "render_cinematic",
        "Render the active camera to a NEW PNG at display_seconds, or a full MJPEG AVI. Size 128–1024.",
        json!({"reel":reel,"fps":fps,"display_seconds":sec,"path":string,"size":int}),
        &["path"],
    );
    add(
        "optimize_animation",
        "Simplify solved FK keys with measured world-joint and blade distance and local angle limits. Without path dry-run, otherwise save new .animproj.",
        json!({"fps":fps,"position_m":num,"angle_deg":num,"path":string}),
        &[],
    );
    add(
        "measure_animation_error",
        "Measure same-rig, same-duration motion against a saved candidate at keys and subframes.",
        json!({"fps":fps,"path":string}),
        &["path"],
    );
    add(
        "audit_clips",
        "Audit clips, contacts, Impact hits and loop seams. Defaults to all current clips. Optional absolute .animproj paths select their active clips.",
        json!({"clip_ids":array(int.clone()),"projects":array(string.clone()),"fps":fps,"looped":flag,"planted_nodes":array(int.clone())}),
        &[],
    );
    add(
        "export_gameplay_json",
        "Write events, hit windows, montage gates, anchors and root samples in source seconds to NEW JSON.",
        json!({"clip_ids":array(int.clone()),"root_id":int,"fps":fps,"path":string}),
        &["path"],
    );
    tools
}

fn secondary_settings(p: &Project, a: &Value) -> Result<crate::secondary::Settings> {
    let (from, to) = bounds(p, a)?;
    let mut settings = crate::secondary::Settings::preset(field(a, "driver_id")?, to - from);
    settings.from_seconds = from;
    settings.to_seconds = to;
    settings.release_seconds += from;
    if a["channel"] == "ik_target" {
        settings.limit = 0.05;
    }
    let mut merged = json!(settings);
    for (k, v) in a.as_object().context("Expected arguments")? {
        if k != "revision" && k != "name" {
            merged[k] = v.clone();
        }
    }
    arguments(&merged)
}

#[derive(Default)]
pub(super) struct Session {
    clipboard: Option<(u64, Frame)>,
    recording: Option<Recording>,
}
struct Recording {
    revision: u64,
    draft: Project,
    take: Take,
    passes: u32,
    started: Option<Instant>,
    timed: Option<bool>,
    elapsed: f64,
}

fn times(p: &Project) -> Result<Vec<f32>> {
    let id = p.clip_id.context("Select a clip")?;
    let mut out = Vec::new();
    for t in &p.clip(id)?.tracks {
        out.extend_from_slice(&t.times);
    }
    for c in &p.content.chains {
        if let Some(k) = c.keys.get(&id) {
            out.extend(k.iter().map(|k| k.time_seconds))
        }
    }
    for c in &p.content.appendages {
        if let Some(k) = c.keys.get(&id) {
            out.extend(k.iter().map(|k| k.time_seconds))
        }
    }
    out.sort_by(f32::total_cmp);
    out.dedup_by(|a, b| (*a - *b).abs() <= crate::keys::TIME_EPSILON);
    Ok(out)
}
fn axis(name: &str) -> Result<usize> {
    ["X", "Y", "Z"]
        .iter()
        .position(|x| *x == name)
        .context("Invalid axis")
}
fn rule_info(p: &Project, node: usize) -> Result<Value> {
    let n = p
        .rig()?
        .nodes
        .get(node)
        .filter(|n| n.joint)
        .context("Unknown joint")?;
    let r = p.rule(node);
    let chain = p.content.chains.iter().find(|c| c.mid_id == node);
    Ok(
        json!({"node_id":node,"name":n.name,"rule":r,"directions":[r.direction(0),r.direction(1),r.direction(2)],"chain_id":chain.map(|c|c.id),"root_limits":chain.and_then(|c|c.root_limits)}),
    )
}
fn field<T: DeserializeOwned>(a: &Value, k: &str) -> Result<T> {
    serde_json::from_value(a.get(k).with_context(|| format!("Missing {k}"))?.clone())
        .with_context(|| format!("Invalid {k}"))
}
fn opt<T: DeserializeOwned>(a: &Value, k: &str) -> Result<Option<T>> {
    a.get(k).map(|_| field(a, k)).transpose()
}
fn rate(a: &Value) -> Result<u32> {
    let fps = opt(a, "fps")?.unwrap_or(30);
    ensure!((1..=240).contains(&fps), "Use 1..240 fps");
    Ok(fps)
}
fn bounds(p: &Project, a: &Value) -> Result<(f32, f32)> {
    p.clip_id.context("Choose a clip")?;
    let from = opt(a, "from_seconds")?.unwrap_or(0.);
    let to = opt(a, "to_seconds")?.unwrap_or(p.duration());
    ensure!(
        0. <= from && from < to && to <= p.duration(),
        "Use a nonempty range inside the active clip"
    );
    Ok((from, to))
}
fn summary(p: &Project) -> Result<Value> {
    let pose = p.pose(p.clip_id, p.time)?;
    let mut v = metadata(p);
    v["ik"] = json!(pose.ik);
    v["contacts"] = json!(p.contacts_at(&pose));
    Ok(v)
}

fn staged(p: &Project, a: &Value) -> Result<Project> {
    let mut d = p.scratch();
    d.overrides.clone_from(&p.overrides);
    let id = d.clip_id.context("Select a clip")?;
    if let Some(edits) = opt::<Vec<PoseEdit>>(a, "edits")?
        && !edits.is_empty()
    {
        d.set_pose(d.revision, edits)?;
    }
    for input in opt::<Vec<Value>>(a, "goals")?.unwrap_or_default() {
        let chain = field(&input, "chain_id")?;
        let c = d
            .content
            .chains
            .iter()
            .find(|c| c.id == chain && c.enabled)
            .context("Unknown or disabled IK")?;
        let goal = Goal {
            target: field(&input, "target")?,
            pole: opt(&input, "pole")?.unwrap_or_else(|| c.sample(Some(id), d.sample_time()).pole),
        };
        d.edit_ik(
            d.revision,
            chain,
            IkEdit::SetGoal {
                at: Some((id, d.time)),
                goal,
            },
        )?;
    }
    for input in opt::<Vec<Value>>(a, "controls")?.unwrap_or_default() {
        d.edit_appendage(
            d.revision,
            field(&input, "controller_id")?,
            appendage::Edit::UpsertKey {
                clip_id: id,
                time_seconds: d.time,
                values: field(&input, "values")?,
            },
        )?;
    }
    Ok(d)
}
fn joints(p: &mut Project, name: &str, a: &Value) -> Result<Value> {
    match name {
        "get_joint_rules" => {
            let ids = if let Some(id) = opt(a, "node_id")? {
                vec![id]
            } else {
                p.rig()?
                    .nodes
                    .iter()
                    .enumerate()
                    .filter_map(|(i, n)| n.joint.then_some(i))
                    .collect()
            };
            let rules = ids
                .into_iter()
                .map(|n| rule_info(p, n))
                .collect::<Result<Vec<_>>>()?;
            Ok(json!({"revision":p.revision,"joints":rules}))
        }
        "set_joint_rule" => {
            let n = field(a, "node_id")?;
            rule_info(p, n)?;
            let mut rule = p.rule(n);
            if let Some(v) = opt(a, "enabled")? {
                rule.enabled = v;
            }
            ensure!(
                a.get("steps").is_some() == a.get("turn_axis").is_some(),
                "Provide steps and turn_axis together"
            );
            if let Some(turn) = opt::<String>(a, "turn_axis")? {
                let steps = field::<i32>(a, "steps")? % 8;
                let v = [Vec3::X, Vec3::Y, Vec3::Z][axis(&turn)?];
                rule.frame = (rule.frame
                    * Quat::from_axis_angle(v, steps as f32 * std::f32::consts::FRAC_PI_4))
                .normalize();
            }
            if let Some(mode) = opt::<String>(a, "hinge")? {
                rule.hinge = if mode == "free" {
                    ensure!(
                        !p.content.chains.iter().any(|c| c.mid_id == n),
                        "An IK middle joint must use a hinge"
                    );
                    None
                } else {
                    Some(axis(&mode)?)
                };
            }
            if let Some(v) = opt(a, "axes")? {
                rule.axes = v;
            }
            if let Some(v) = opt(a, "bounds_deg")? {
                rule.bounds = v;
            }
            p.set_rule(n, rule)?;
            Ok(json!({"revision":p.revision,"joint":rule_info(p,n)?}))
        }
        "set_root_limits" => {
            p.edit_ik(
                p.revision,
                field(a, "chain_id")?,
                IkEdit::RootLimits(field(a, "bounds_deg")?),
            )?;
            Ok(metadata(p))
        }
        _ => {
            let id = field(a, "chain_id")?;
            let chain = p
                .content
                .chains
                .iter()
                .find(|c| c.id == id && c.enabled)
                .context("Unknown or disabled IK")?;
            let pose = p.pose(p.clip_id, p.time)?;
            let current = pose
                .ik
                .iter()
                .find(|s| s.chain_id == id)
                .and_then(|s| s.bend_degrees)
                .context("No IK solution")?;
            let angle = field::<f32>(a, "degrees")?;
            ensure!(
                (chain.min_bend_degrees..=chain.max_bend_degrees).contains(&angle),
                "Angle outside joint limits"
            );
            let [root, mid, tip] = chain.joints().map(|i| pose.world[i].w_axis.truncate());
            let axis = pose.world[chain.mid_id]
                .transform_vector3(chain.axis)
                .normalize();
            let target =
                mid + Quat::from_axis_angle(axis, (angle - current).to_radians()) * (tip - mid);
            let pole = mid + (target - root).normalize_or_zero().cross(axis) * 0.5;
            p.edit_ik(
                p.revision,
                id,
                IkEdit::SetGoal {
                    at: Some((p.clip_id.context("Select clip")?, p.time)),
                    goal: Goal { target, pole },
                },
            )?;
            summary(p)
        }
    }
}
impl Session {
    pub(super) fn invoke(
        &mut self,
        shared: &SharedProject,
        name: &str,
        a: &Value,
    ) -> Result<Value> {
        static TOOLS: std::sync::OnceLock<Vec<Value>> = std::sync::OnceLock::new();
        let schema = TOOLS
            .get_or_init(definitions)
            .iter()
            .find(|t| t["name"] == name);
        if self.recording.is_some() {
            ensure!(
                matches!(
                    name,
                    "get_recording"
                        | "record_sample"
                        | "stop_recording"
                        | "cancel_recording"
                        | "get_project"
                        | "get_rig"
                        | "get_pose"
                        | "render_preview"
                ),
                "Stop or cancel recording first"
            );
        }
        let Some(tool) = schema else {
            return call(shared, name, a);
        };
        let fields = &tool["inputSchema"]["properties"];
        for key in a.as_object().context("Expected arguments object")?.keys() {
            ensure!(fields.get(key).is_some(), "Unknown argument {key}");
        }
        for key in tool["inputSchema"]["required"].as_array().unwrap() {
            ensure!(a.get(key.as_str().unwrap()).is_some(), "Missing {key}");
        }
        let mut lock = write_project(shared)?;
        let p = &mut *lock;
        p.check_revision(field(a, "revision")?)?;
        if matches!(name, "list_library_poses" | "edit_library_pose") {
            if name == "edit_library_pose" {
                p.pose_library(
                    p.revision,
                    &field::<String>(a, "action")?,
                    &field::<String>(a, "name")?,
                    opt(a, "new_name")?,
                    opt(a, "mirror")?.unwrap_or(false),
                    opt(a, "weight")?.unwrap_or(1.),
                )?;
            }
            return Ok(
                json!({"revision":p.revision,"names":p.content.library.keys().collect::<Vec<_>>(),"time_seconds":p.time}),
            );
        }
        if name == "set_cinematic" {
            let preset = opt::<bool>(a, "preset")?.unwrap_or(false);
            let remove = opt::<bool>(a, "remove")?.unwrap_or(false);
            let mut reel = opt(a, "reel")?;
            ensure!(
                usize::from(preset) + usize::from(remove) + usize::from(reel.is_some()) == 1,
                "Supply exactly one of reel, preset or remove"
            );
            if preset {
                reel = Some(crate::cinema::Reel::preset(p)?);
            }
            p.set_reel(p.revision, reel)?;
            return Ok(json!({"revision":p.revision,"clip_id":p.clip_id,"reel":p.reel()}));
        }
        if finish::TOOLS.contains(&name) {
            let snap = inspection::snapshot(p)?;
            drop(lock);
            return finish::run(&snap, name, a);
        }
        if production::TOOLS.contains(&name) {
            let snap = inspection::snapshot(p)?;
            drop(lock);
            return production::run(&snap, name, a);
        }
        if matches!(name, "sample_motion_graph" | "bake_animation_layers") {
            let snap = inspection::snapshot(p)?;
            drop(lock);
            return graph::sample(&snap, name, a);
        }
        if matches!(name, "preview_secondary_motion" | "apply_secondary_motion") {
            let settings = secondary_settings(p, a)?;
            let snap = inspection::snapshot(p)?;
            drop(lock);
            let motion = snap.secondary_motion(settings)?;
            if name == "preview_secondary_motion" {
                return Ok(json!(motion));
            }
            let label = opt::<String>(a, "name")?.unwrap_or_else(|| "Secondary motion".into());
            let mut p = write_project(shared)?;
            let id = p.add_secondary(&motion, label)?;
            return Ok(
                json!({"layer_id":id,"revision":p.revision,"clip_id":p.clip_id,"samples":motion.times_seconds.len(),"settings":motion.settings}),
            );
        }
        if name == "analyze_weapon_sweep" {
            let snap = inspection::snapshot(p)?;
            drop(lock);
            let attack = opt(a, "attack")?
                .or_else(|| snap.attack().cloned())
                .context("Set a combat track first")?;
            return Ok(json!(snap.weapon_report(attack, rate(a)?)?));
        }
        if matches!(name, "get_combat_track" | "set_combat_track") {
            let clip = p.clip_id.context("Select a clip")?;
            if name == "set_combat_track" {
                let attack: Option<crate::combat::Attack> = opt(a, "attack")?;
                ensure!(
                    attack.is_some() != opt::<bool>(a, "remove")?.unwrap_or(false),
                    "Specify attack or remove"
                );
                p.set_attack(p.revision, attack)?;
            }
            let track = p.attack();
            let range = if a.get("from_seconds").is_some() || a.get("to_seconds").is_some() {
                Some(bounds(p, a)?)
            } else {
                None
            };
            let events: Vec<_> = track
                .into_iter()
                .flat_map(|a| a.events.iter())
                .filter(|e| {
                    range.is_none_or(|(start, end)| {
                        (start == 0. || e.time_seconds > start) && e.time_seconds <= end
                    })
                })
                .collect();
            return Ok(
                json!({"revision":p.revision,"clip_id":clip,"events":events,"saved":track.is_some(),"attack":track.cloned().unwrap_or_else(||crate::combat::Attack::preset(p)),"phase":track.map(|a|a.phase(p.time))}),
            );
        }
        if graph::NAMES.contains(&name) {
            return graph::run(p, name, a);
        }
        if name == "analyze_balance" {
            let d = inspection::snapshot(p)?;
            drop(lock);
            return mechanics::scan(&d, a);
        }
        if matches!(
            name,
            "get_body_mechanics"
                | "set_full_body_ik"
                | "set_body_mass"
                | "set_body_contact"
                | "set_weight_shift"
        ) {
            return mechanics::run(p, name, a);
        }
        if inspection::TOOLS.contains(&name) {
            let shot = inspection::snapshot(p)?;
            drop(lock);
            return inspection::run(&shot, name, a);
        }
        if name == "cancel_recording" {
            ensure!(self.recording.take().is_some(), "No recording");
            return Ok(metadata(p));
        }
        if name == "get_recording" {
            return Ok(
                json!({"revision":p.revision,"active":self.recording.is_some(),"cursor":self.recording.as_ref().map(|r|r.take.cursor()),"end":self.recording.as_ref().map(|r|r.take.end)}),
            );
        }
        if let Some(r) = &self.recording {
            ensure!(
                p.revision == r.revision && p.clip_id == r.draft.clip_id,
                "Recording became stale. Cancel it."
            );
        }
        if name == "render_preview" {
            let src = self.recording.as_ref().map_or(&*p, |r| &r.draft);
            let mut shot = if a.get("mode").is_some() {
                ensure!(
                    self.recording.is_none() && !src.has_pose_overrides(),
                    "Finish recording or clear overrides before testing transitions"
                );
                range_draft(src, a, false)?
            } else {
                let mut d = src.scratch();
                d.overrides.clone_from(&src.overrides);
                d
            };
            shot.time = opt(a, "time_seconds")?.unwrap_or(src.time);
            return render::run(&shot, a, p.revision);
        }
        if name == "create_avatar" {
            ensure!(
                !p.dirty && !p.has_pose_overrides(),
                "Save project and capture or clear overrides before replacing"
            );
            let rig = field::<String>(a, "rig")?;
            ensure!(matches!(rig.as_str(), "R6" | "R15"), "Use R6 or R15");
            let duration = opt::<f32>(a, "duration_seconds")?.unwrap_or(1.);
            ensure!(
                duration.is_finite() && duration > 0. && duration <= 3600.,
                "Use duration in (0,3600]"
            );
            crate::avatar::create_avatar(p, rig == "R15")?;
            Arc::make_mut(&mut p.content.clips[0]).duration = duration;
            self.clipboard = None;
            return Ok(metadata(p));
        }
        p.rig()?;
        if p.has_pose_overrides() {
            ensure!(
                matches!(
                    name,
                    "copy_pose"
                        | "shoot_frame"
                        | "store_pose"
                        | "mirror_pose"
                        | "list_props"
                        | "get_surface"
                        | "get_joint_rules"
                        | "get_timeline"
                ),
                "Capture or clear temporary pose first"
            );
        }
        match name {
            "set_joint_rule" | "get_joint_rules" | "set_root_limits" | "set_ik_bend" => {
                joints(p, name, a)
            }
            "copy_pose" => {
                self.clipboard = Some((p.source, Frame::read(p, Preview::default())?));
                Ok(metadata(p))
            }
            "paste_pose" | "mirror_pose" => {
                let frame = if name == "mirror_pose" {
                    Frame::read(p, Preview::default())?.mirror(p)?
                } else {
                    let (_, data) = self
                        .clipboard
                        .as_ref()
                        .filter(|(id, _)| *id == p.source)
                        .context("Copy a pose on this rig first")?;
                    if opt(a, "mirror")?.unwrap_or(false) {
                        data.mirror(p)?
                    } else {
                        data.clone()
                    }
                };
                frame.store(p)?;
                p.overrides.clear();
                summary(p)
            }
            "shoot_frame" | "store_pose" => {
                let fps = rate(a)? as f32;
                let at = p.time;
                let d = staged(p, a)?;
                let frame = Frame::read(&d, Preview::default())?;
                let mut result = summary(&d)?;
                let next = (name == "shoot_frame").then_some(((at * fps).round() + 1.) / fps);
                frame.write_pose(p, next)?;
                p.overrides.clear();
                if let Some(t) = next {
                    p.time = t;
                }
                result["captured_seconds"] = json!(at);
                result
                    .as_object_mut()
                    .unwrap()
                    .extend(metadata(p).as_object().unwrap().clone());
                Ok(result)
            }
            "get_timeline" => {
                let fps = rate(a)?;
                let times = times(p)?;
                let prev = times.iter().rev().find(|&&t| t < p.time - 1e-5);
                let next = times.iter().find(|&&t| t > p.time + 1e-5);
                let spans = p
                    .content
                    .transitions
                    .iter()
                    .filter(|s| Some(s.clip) == p.clip_id)
                    .collect::<Vec<_>>();
                Ok(
                    json!({"revision":p.revision,"clip_id":p.clip_id,"time_seconds":p.time,"fps":fps,"combat":p.attack(),"graph_times_seconds":p.graph_times(),"body_times_seconds":p.body_times(),"times_seconds":times,"frames":times.iter().map(|t|t*fps as f32).collect::<Vec<_>>(),"previous":prev,"next":next,"transitions":spans}),
                )
            }
            "apply_range" | "preview_range" => range(p, a, name == "apply_range"),
            "start_recording" => {
                let (start, end) = bounds(p, a)?;
                let passes = opt(a, "passes")?.unwrap_or(0);
                ensure!(passes <= 6, "Use up to six filter passes");
                let mut draft = p.scratch();
                draft.time = start;
                let take = Take::arm(&draft, start, end, rate(a)? as f32)?;
                self.recording = Some(Recording {
                    revision: p.revision,
                    draft,
                    take,
                    passes,
                    started: None,
                    timed: None,
                    elapsed: 0.,
                });
                Ok(json!({"revision":p.revision,"armed":true,"start":start,"end":end}))
            }
            "record_sample" => {
                let r = self.recording.as_mut().context("Start a recording first")?;
                ensure!(
                    r.take.cursor() < r.take.end,
                    "Take complete. Call stop_recording"
                );
                let now = Instant::now();
                let explicit = opt::<f64>(a, "elapsed_seconds")?;
                ensure!(
                    r.timed.is_none_or(|v| v == explicit.is_some()),
                    "Do not mix live and timestamped samples"
                );
                let elapsed = explicit.unwrap_or_else(|| {
                    r.started
                        .map_or(0., |start| now.duration_since(start).as_secs_f64())
                });
                ensure!(
                    elapsed >= r.elapsed && elapsed.is_finite(),
                    "Timestamps must be nonnegative and monotonic"
                );
                let draft = staged(&r.draft, a)?;
                let frame = Frame::read(&draft, Preview::default())?;
                let mut v = summary(&draft)?;
                if r.started.is_none() && elapsed == 0. {
                    r.take = Take::arm(&draft, r.take.start, r.take.end, r.take.fps)?;
                }
                r.take.clock = Some(0.);
                let complete = r.take.sample(elapsed, frame);
                r.started.get_or_insert(now);
                r.elapsed = elapsed;
                r.timed = Some(explicit.is_some());
                r.draft = draft;
                v["revision"] = json!(p.revision);
                v["time_seconds"] = json!(r.take.cursor());
                v["complete"] = json!(complete);
                Ok(v)
            }
            "stop_recording" => {
                let r = self.recording.as_ref().context("No recording")?;
                let mut take = r.take.clone();
                take.finish_filtered(p, r.passes)?;
                self.recording = None;
                let mut v = metadata(p);
                v["recorded_seconds"] = json!([take.start, take.cursor()]);
                Ok(v)
            }
            _ => props(p, name, a),
        }
    }
}

fn range_draft(p: &Project, a: &Value, apply: bool) -> Result<Project> {
    let (from, to) = bounds(p, a)?;
    let fps = rate(a)?;
    let clip = p.clip_id.unwrap();
    let mode = field::<String>(a, "mode")?;
    let mut d = p.scratch();
    match mode.as_str() {
        "play" if !apply => {}
        "denoise" => {
            let passes = opt(a, "passes")?.unwrap_or(1);
            ensure!((1..=6).contains(&passes), "Use 1..6 filter passes");
            Take::denoise(&mut d, from, to, fps as f32, passes)?;
        }
        "smooth" | "hold" | "original" => {
            let curve = match mode.as_str() {
                "smooth" => Curve::Ease,
                "hold" => Curve::Hold,
                _ => Curve::Original,
            };
            d.content.transition(Span {
                clip,
                from,
                to,
                curve,
            })?;
        }
        _ => bail!("Unknown range mode"),
    }
    d.content.validate(p.rig()?)?;
    Ok(d)
}
fn range(p: &mut Project, a: &Value, apply: bool) -> Result<Value> {
    let d = range_draft(p, a, apply)?;
    let (from, to) = bounds(p, a)?;
    let fps = rate(a)?;
    let clip = p.clip_id.unwrap();
    let mode = field::<String>(a, "mode")?;
    let contacts = d.export_snapshot()?.scan(clip, from, to, fps)?;
    let mut result = json!({"revision":p.revision,"clip_id":clip,"applied":apply,"mode":mode,"fps":fps,"intervals":contacts,"exceeded":contacts.iter().filter(|c|c.hit.exceeded).count()});
    if apply {
        p.commit(d.content);
        result["revision"] = json!(p.revision);
        return Ok(result);
    }
    let loops = opt::<usize>(a, "loops")?.unwrap_or(1);
    ensure!((1..=10).contains(&loops), "Use 1..10 loops");
    let ids = opt::<Vec<usize>>(a, "node_ids")?.unwrap_or_default();
    ensure!(
        ids.iter().all(|i| p
            .rig
            .as_ref()
            .unwrap()
            .nodes
            .get(*i)
            .is_some_and(|n| n.joint)),
        "Invalid joint in node_ids"
    );
    let points = if opt(a, "keys_only")?.unwrap_or(false) {
        times(&d)?
            .into_iter()
            .filter(|t| *t >= from && *t <= to)
            .collect::<Vec<_>>()
    } else {
        let n = ((to - from) * fps as f32).ceil() as usize;
        ensure!(n < 600, "Use a shorter preview range (up to 600 samples)");
        let mut ticks = (0..n)
            .map(|i| from + i as f32 / fps as f32)
            .filter(|t| *t < to - 1e-6)
            .collect::<Vec<_>>();
        ticks.push(to);
        ticks
    };
    ensure!(
        points.len() <= 600 / loops
            && points.len() * loops * (ids.len() + p.content.props.len() + p.content.chains.len())
                <= 25000,
        "Reduce samples, loops or joint count"
    );
    let mut samples = Vec::new();
    for &time in &points {
        let pose = d.pose(Some(clip), time)?;
        let joints=ids.iter().map(|&i|json!({"node_id":i,"local":pose.local[i],"world_m":pose.world[i].w_axis.truncate()})).collect::<Vec<_>>();
        let props = d
            .content
            .props
            .iter()
            .map(|v| v.matrix(d.rig.as_ref().unwrap(), &pose))
            .collect::<Vec<_>>();
        samples.push(json!({"time_seconds":time,"frame":time*fps as f32,"joints":joints,"ik":pose.ik,"appendages":pose.appendages,"prop_matrices":props}));
    }
    result["samples"] = Value::Array((0..loops).flat_map(|_| samples.iter().cloned()).collect());
    Ok(result)
}

fn mount(v: &Value) -> Result<Mount> {
    if let Some(id) = opt(v, "node_id")? {
        ensure!(
            v.as_object().unwrap().len() == 1,
            "Use either a node or surface"
        );
        return Ok(Mount::Node(id));
    }
    Ok(Mount::Surface {
        surface: field(v, "surface")?,
        triangle: field(v, "triangle")?,
        weights: field(v, "weights")?,
    })
}
fn props(p: &mut Project, name: &str, a: &Value) -> Result<Value> {
    let rig = p.rig()?;
    if name == "get_surface" {
        let i = field::<usize>(a, "surface")?;
        let mesh = rig.surfaces.get(i).context("Unknown surface")?;
        let start = opt::<usize>(a, "start")?.unwrap_or(0);
        let count = opt::<usize>(a, "count")?.unwrap_or(32);
        ensure!(
            start <= mesh.triangles.len() && (1..=256).contains(&count),
            "Invalid triangle page"
        );
        let pose = p.pose(p.clip_id, p.time)?;
        let vertices = rig.display_positions(mesh, &pose);
        let page = mesh
            .triangles
            .iter()
            .enumerate()
            .skip(start)
            .take(count)
            .map(|(n, t)| json!({"triangle":n,"vertices_m":t.map(|i|vertices[i])}))
            .collect::<Vec<_>>();
        return Ok(
            json!({"revision":p.revision,"surface":i,"triangle_count":mesh.triangles.len(),"triangles":page}),
        );
    }
    if name == "list_props" {
        let time = opt(a, "time_seconds")?.unwrap_or(p.time);
        let pose = p.pose(p.clip_id, time)?;
        let items=p.content.props.iter().enumerate().map(|(i,v)|{
            let mount=match v.mount{
                Mount::Node(n)=>json!({"node_id":n}),
                Mount::Surface{surface,triangle,weights}=>json!({"surface":surface,"triangle":triangle,"weights":weights})
            };
            json!({"prop_id":i,"name":v.name,"offset_m":v.offset,"degrees":v.degrees,"scale":v.scale,"mount":mount,"world_matrix_columns":v.matrix(rig,&pose).to_cols_array_2d()})
        }).collect::<Vec<_>>();
        return Ok(json!({"revision":p.revision,"time_seconds":time,"props":items}));
    }
    let mut state = p.content.clone();
    let i = if name == "add_prop" {
        let prop = match field::<String>(a, "source")?.as_str() {
            "sword" => Prop::sword(0),
            "glb" => {
                let file = field::<String>(a, "path")?;
                let path = Path::new(&file);
                ensure!(
                    path.is_absolute()
                        && path
                            .extension()
                            .is_some_and(|s| s.eq_ignore_ascii_case("glb")),
                    "Pass an absolute GLB path"
                );
                Prop::load(path, 0)?
            }
            _ => bail!("Use sword or glb"),
        };
        state.props.push(prop);
        state.props.len() - 1
    } else {
        field(a, "prop_id")?
    };
    let v = state.props.get_mut(i).context("Unknown prop_id")?;
    if name == "remove_prop" {
        state.remove_item(i);
    } else {
        if let Some(m) = a.get("mount") {
            v.mount = mount(m)?;
        }
        if let Some(s) = opt::<String>(a, "name")? {
            ensure!(!s.trim().is_empty(), "Empty prop name");
            v.name = s;
        }
        if let Some(o) = opt(a, "offset_m")? {
            v.offset = o;
        }
        if let Some(r) = opt(a, "degrees")? {
            v.degrees = r;
        }
        if let Some(s) = opt(a, "scale")? {
            v.scale = s;
        }
    }
    state.validate(rig)?;
    p.commit(state);
    Ok(json!({"revision":p.revision,"prop_id":i,"prop_count":p.content.props.len()}))
}
