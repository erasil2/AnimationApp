use super::*;
use crate::graph::{ArcEdit, Channel, Curve, LayerEdit};

pub(super) const NAMES: [&str; 6] = [
    "get_animation_graph",
    "edit_animation_layer",
    "set_graph_curves",
    "set_motion_arc",
    "sample_motion_graph",
    "bake_animation_layers",
];

fn edit_args<T: DeserializeOwned>(a: &Value) -> Result<T> {
    let mut obj = a.clone();
    obj.as_object_mut()
        .context("Expected arguments")?
        .remove("revision");
    arguments(&obj)
}

pub(super) fn run(p: &mut Project, name: &str, a: &Value) -> Result<Value> {
    let id = p.clip_id.context("Choose a clip")?;
    let rev = p.revision;
    let mut out = json!({"clip_id":id});
    match name {
        "get_animation_graph" => {
            if a.get("node_id").is_some() {
                let ch = opt(a, "channel")?.unwrap_or(Channel::Translation);
                let axis = opt(a, "axis")?.unwrap_or(0);
                out["base_curve"] = json!(p.base_curve(field(a, "node_id")?, ch, axis)?);
            }
            out["duration_seconds"] = json!(p.duration());
        }
        "edit_animation_layer" => {
            let edit: LayerEdit = edit_args(a)?;
            out["layer_id"] = json!(p.edit_layer(rev, edit)?);
        }
        "set_graph_curves" => {
            let curves: Vec<Curve> = field(a, "curves")?;
            p.set_curves(rev, field(a, "layer_id")?, curves)?;
        }
        "set_motion_arc" => {
            let arc: ArcEdit = edit_args(a)?;
            p.set_arc(rev, arc)?;
        }
        _ => bail!("Unknown graph action"),
    }
    out["revision"] = json!(p.revision);
    out["layers"] = json!(p.stack().map(|s| s.layers.as_slice()).unwrap_or_default());
    Ok(out)
}

pub(super) fn sample(p: &Project, name: &str, a: &Value) -> Result<Value> {
    let fps = rate(a)?;
    let mut out = json!({"revision":p.revision,"clip_id":p.clip_id,"fps":fps});
    if name == "bake_animation_layers" {
        let path = field::<String>(a, "path")?;
        let n = p.bake_graph(Path::new(&path), fps)?;
        out["path"] = json!(path);
        out["samples"] = json!(n);
    } else {
        let (from, to) = bounds(p, a)?;
        let node = field(a, "node_id")?;
        let rows = p.graph_samples(node, from, to, fps)?;
        out["node_id"] = json!(node);
        out["step_seconds"] = json!((to - from) / (rows.len() - 1) as f32);
        out["samples"] = json!(rows);
    }
    Ok(out)
}
