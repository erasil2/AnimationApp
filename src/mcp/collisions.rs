use super::*;
use crate::collision::{Group, Hitbox, Setting};

pub(super) fn definitions() -> Vec<Value> {
    let n = json!({"type":"integer","minimum":0});
    let ids = json!({"type":"array","items":n,"uniqueItems":true});
    let xyz = json!({"type":"array","items":{"type":"number"},"minItems":3,"maxItems":3});
    let sec = json!({"type":"number","minimum":0});
    let mut scan = json!({"revision":n,"clip_id":n,"from_seconds":sec,"to_seconds":sec,"fps":{"type":"integer","minimum":1,"maximum":240}});
    let mut list = vec![
        tool(
            "get_collisions",
            "Read per-joint collision volumes, directional settings and current overlaps. Local boxes in metres. Depth in studs.",
            json!({}),
            &[],
        ),
        tool(
            "set_collisions",
            "Atomically edit directional rules and/or bone hitboxes. shape=box or ellipsoid requires full thickness_studs in local units. child selects the endpoint. Use auto with only part to reset.",
            json!({"revision":n,"hitboxes":{"type":"array","minItems":1,"items":{
                "type":"object","additionalProperties":false,"required":["part","shape"],
                "properties":{"part":n,"shape":{"enum":["auto","box","ellipsoid"]},"child":n,"offset_studs":xyz,
                "thickness_studs":{"type":"number","minimum":0.001,"maximum":100000},"depth_studs":{"type":"number","minimum":0.001,"maximum":100000},"length_studs":{"type":"number","minimum":0.001,"maximum":100000}}
            }},"settings":{"type":"array","minItems":1,"items":{
                "type":"object","additionalProperties":false,"required":["part","targets","percent","enabled"],
                "properties":{"part":n,"targets":ids,"percent":{"type":"number","minimum":0,"maximum":100},"enabled":{"type":"boolean"}}
            }}}),
            &["revision"],
        ),
        tool(
            "transform_group",
            "Key a world-space group move or rotation on the current frame. All joints and affected IK goals stop together at the earliest collision limit.",
            json!({"revision":n,"group":{"type":"object","additionalProperties":false,"required":["parts","shift_studs","degrees"],"properties":{"parts":ids,"shift_studs":xyz,"degrees":xyz,"pivot_studs":xyz}}}),
            &["revision", "group"],
        ),
    ];
    let mut seek = scan.clone();
    seek["index"] = n;
    scan["preview_smooth"] = json!({"type":"boolean"});
    list.push(tool("check_collisions","Scan actual poses between frames and report ordered intervals and peak times. preview_smooth tests Smooth on the requested range without changing keys.",scan,&["revision","clip_id"]));
    list.push(tool("seek_collision","Rescan the saved trajectory with the same range and fps and seek the zero-based interval index. Pauses the timeline and highlights the pair.",seek,&["revision","clip_id","index"]));
    list
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    revision: u64,
    #[serde(default)]
    settings: Vec<Setting>,
    #[serde(default)]
    hitboxes: Vec<Hitbox>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Move {
    revision: u64,
    group: Group,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Scan {
    revision: u64,
    clip_id: usize,
    from_seconds: Option<f32>,
    to_seconds: Option<f32>,
    fps: Option<u32>,
    preview_smooth: Option<bool>,
    index: Option<usize>,
}
pub(super) fn run(shared: &SharedProject, name: &str, args: &Value) -> Result<Value> {
    match name {
        "get_collisions" => {
            let _: Empty = arguments(args)?;
            let p = shared.read().unwrap();
            let rig = p.rig()?;
            let pose = p.pose(p.clip_id, p.time)?;
            let bodies:Vec<_>=rig.nodes.iter().enumerate().filter(|(_,n)|n.joint).map(|(i,n)|{
                let spec=p.content.hitbox(i);
                let hull=spec.world(rig,pose.world[i]);
                let (thickness,length)=spec.default_sizes(rig);
                json!({"node_id":i,"name":n.name,"box_m":rig.colliders[i],"setting":p.content.collisions.get(&i),
                    "hitbox":spec,"children":rig.bone_tips[i].iter().map(|(id,_)|id).collect::<Vec<_>>(),
                    "bone_child":spec.tip(rig).map(|v|v.0),"suggested_thickness_studs":thickness,"bone_length_studs":length,
                    "world_center_m":hull.center,"world_half_axes_m":hull.edges})
            }).collect();
            let overlaps = p.contacts_at(&pose);
            Ok(
                json!({"revision":p.revision,"bodies":bodies,"overlaps":overlaps,"selected_interval":p.collision_focus.filter(|m|(p.time-m.time_seconds).abs()<1e-6)}),
            )
        }
        "set_collisions" => {
            let a: Settings = arguments(args)?;
            let mut p = write_project(shared)?;
            if a.hitboxes.is_empty() {
                p.configure_collisions(a.revision, a.settings)?;
            } else {
                p.edit_contacts(a.revision, a.settings, a.hitboxes)?;
            }
            Ok(metadata(&p))
        }
        "transform_group" => {
            let a: Move = arguments(args)?;
            let mut p = write_project(shared)?;
            let t = p.transform_group(a.revision, a.group)?;
            let mut result = metadata(&p);
            result["accepted_fraction"] = json!(t);
            Ok(result)
        }
        _ => {
            let a: Scan = arguments(args)?;
            let mut snapshot = {
                let p = shared.read().unwrap();
                p.check_revision(a.revision)?;
                ensure!(
                    !p.has_pose_overrides(),
                    "Clear temporary overrides before checking clip motion"
                );
                p.export_snapshot()?
            };
            let from = a.from_seconds.unwrap_or(0.);
            let to = a.to_seconds.unwrap_or(snapshot.clip(a.clip_id)?.duration);
            let smooth = a.preview_smooth.unwrap_or(false);
            if smooth {
                ensure!(
                    name == "check_collisions",
                    "Seeking requires the actual clip trajectory"
                );
                snapshot.content.transition(crate::motion::Span {
                    clip: a.clip_id,
                    from,
                    to,
                    curve: crate::motion::Curve::Ease,
                })?;
            }
            let fps = a.fps.unwrap_or(30);
            let hits = snapshot.scan(a.clip_id, from, to, fps)?;
            if name == "seek_collision" {
                let event = *hits
                    .get(a.index.context("Pass an interval index")?)
                    .context("Unknown collision interval index")?;
                let mut p = write_project(shared)?;
                p.check_revision(a.revision)?;
                p.set_view(Some(a.clip_id), event.time_seconds)?;
                p.collision_focus = Some(event);
                return Ok(json!({"revision":a.revision,"clip_id":a.clip_id,"interval":event}));
            }
            let intervals: Vec<_> = hits
                .iter()
                .enumerate()
                .map(|(index, e)| {
                    let mut v = json!(e);
                    v["index"] = json!(index);
                    v["part_name"] = json!(snapshot.rig.nodes[e.hit.part].name);
                    v["target_name"] = json!(snapshot.rig.nodes[e.hit.target].name);
                    v["frame"] = json!(e.time_seconds * fps as f32);
                    v
                })
                .collect();
            Ok(
                json!({"revision":a.revision,"clip_id":a.clip_id,"fps":fps,"preview_smooth":smooth,"intervals":intervals,"exceeded":hits.iter().filter(|h|h.hit.exceeded).count()}),
            )
        }
    }
}
