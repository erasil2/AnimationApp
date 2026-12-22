use anyhow::{Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    core::SharedProject,
    tracer::{Sample, Settings},
};

use super::{arguments, metadata, tool};

const PAGE_DEFAULT: usize = 128;
const PAGE_MAX: usize = 512;

pub(super) fn definitions() -> Vec<Value> {
    let id = json!({"type":"integer","minimum":0});
    let seconds = json!({"type":"number","minimum":0});
    let vector = json!({"type":"array","items":{"type":"number"},"minItems":3,"maxItems":3});
    let settings = json!({
        "type":"object","additionalProperties":false,
        "required":["name","node_id","clip_id","local_offset","space","start_seconds","end_seconds","frames_per_second","samples_per_frame"],
        "properties":{
            "name":{"type":"string"},"node_id":id,"clip_id":id,
            "local_offset":vector,
            "space":{"oneOf":[
                {"type":"object","required":["kind"],"additionalProperties":false,"properties":{"kind":{"const":"world"}}},
                {"type":"object","required":["kind","node_id"],"additionalProperties":false,"properties":{"kind":{"const":"root"},"node_id":id}}
            ]},
            "start_seconds":seconds,"end_seconds":seconds,
            "frames_per_second":{"type":"number","minimum":1,"maximum":240},
            "samples_per_frame":{"type":"integer","minimum":1,"maximum":16}
        }
    });
    vec![
        tool(
            "create_tracer",
            "Attach a persistent tracer to a joint for a clip. The offset is joint-local; use world space or an ancestor as the moving reference root.",
            json!({"revision":id,"settings":settings}),
            &["revision", "settings"],
        ),
        tool(
            "list_tracers",
            "Read saved tracer IDs, joints, clips, time ranges and sampling settings.",
            json!({"clip_id":id}),
            &[],
        ),
        tool(
            "edit_tracer",
            "Replace tracer settings or remove a tracer. Changes are undoable.",
            json!({"revision":id,"tracer_id":id,"edit":{"oneOf":[
                {"type":"object","additionalProperties":false,"required":["operation","settings"],
                    "properties":{"operation":{"const":"configure"},"settings":settings}},
                {"type":"object","additionalProperties":false,"required":["operation"],"properties":{"operation":{"const":"remove"}}}
            ]}}),
            &["revision", "tracer_id", "edit"],
        ),
        tool(
            "get_trace_samples",
            "Read the same trajectory and speeds as the viewer, sampled after IK and controllers. Page with next_offset and pass the returned revision to keep later pages consistent.",
            json!({"tracer_id":id,"revision":id,"offset":id,
                "limit":{"type":"integer","minimum":1,"maximum":PAGE_MAX,"default":PAGE_DEFAULT}}),
            &["tracer_id"],
        ),
    ]
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateArgs {
    revision: u64,
    settings: Settings,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListArgs {
    clip_id: Option<usize>,
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
enum Edit {
    Configure { settings: Settings },
    Remove,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EditArgs {
    revision: u64,
    tracer_id: u64,
    edit: Edit,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SampleArgs {
    tracer_id: u64,
    revision: Option<u64>,
    offset: Option<usize>,
    limit: Option<usize>,
}

pub(super) fn call(project: &SharedProject, name: &str, args: &Value) -> Option<Result<Value>> {
    Some(match name {
        "create_tracer" => create(project, args),
        "list_tracers" => list(project, args),
        "edit_tracer" => edit(project, args),
        "get_trace_samples" => samples(project, args),
        _ => return None,
    })
}

fn create(project: &SharedProject, args: &Value) -> Result<Value> {
    let args: CreateArgs = arguments(args)?;
    let mut project = super::write_project(project)?;
    let id = project.create_tracer(args.revision, args.settings)?;
    Ok(json!({"created_tracer_id":id,"project":metadata(&project)}))
}

fn list(project: &SharedProject, args: &Value) -> Result<Value> {
    let args: ListArgs = arguments(args)?;
    let project = project.read().unwrap();
    project.rig()?;
    if let Some(id) = args.clip_id {
        project.clip(id)?;
    }
    let tracers: Vec<_> = project
        .content
        .tracers
        .iter()
        .filter(|tracer| args.clip_id.is_none_or(|id| tracer.settings.clip_id == id))
        .collect();
    Ok(json!({"revision":project.revision,"tracers":tracers}))
}

fn edit(project: &SharedProject, args: &Value) -> Result<Value> {
    let args: EditArgs = arguments(args)?;
    let mut project = super::write_project(project)?;
    let settings = match args.edit {
        Edit::Configure { settings } => Some(settings),
        Edit::Remove => None,
    };
    project.edit_tracer(args.revision, args.tracer_id, settings)?;
    Ok(metadata(&project))
}

fn samples(project: &SharedProject, args: &Value) -> Result<Value> {
    let args: SampleArgs = arguments(args)?;
    let limit = args.limit.unwrap_or(PAGE_DEFAULT);
    ensure!(
        (1..=PAGE_MAX).contains(&limit),
        "Trace page size must be between 1 and {PAGE_MAX}"
    );
    let offset = args.offset.unwrap_or(0);
    let project = project.read().unwrap();
    if let Some(revision) = args.revision {
        project.check_revision(revision)?;
    }
    let settings = project.trace_settings(args.tracer_id)?;
    let series = project.trace_series(args.tracer_id)?;
    ensure!(
        offset <= series.samples.len(),
        "Trace offset is past the end of the sample series"
    );
    let stop = (offset + limit).min(series.samples.len());
    let peak = |speed: fn(&Sample) -> Option<f64>| {
        series.samples.iter().enumerate().filter_map(|(index, sample)| {
            speed(sample).map(|value| (index, sample, value))
        }).max_by(|a,b| a.2.total_cmp(&b.2))
            .map(|(index, row, speed)| json!({"sample_index":index,"frame":row.frame,"time_seconds":row.time_seconds,"speed":speed}))
    };
    Ok(json!({
        "revision":project.revision,"tracer_id":args.tracer_id,"settings":settings,
        "sample_rate_hz":settings.sample_rate_hz(),"total_samples":series.samples.len(),
        "offset":offset,"next_offset":(stop < series.samples.len()).then_some(stop),
        "units":{"position":"m","time":"s","linear_speed":"m/s","angular_speed":"deg/s",
            "orientation":"XYZW quaternion, rotational channels without scale"},
        "peaks":{"linear":peak(|row|row.linear_meters_per_second),"angular":peak(|row|row.angular_degrees_per_second)},
        "samples":&series.samples[offset..stop]
    }))
}
