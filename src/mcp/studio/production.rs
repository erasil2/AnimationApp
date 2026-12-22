use super::*;
use crate::production::{montage::Plan, save};
pub(super) const TOOLS: [&str; 7] = [
    "get_retarget_map",
    "retarget_animation",
    "get_montage",
    "preview_montage",
    "build_montage",
    "sample_root_motion",
    "evaluate_combo",
];
pub(super) fn run(p: &Project, name: &str, a: &Value) -> Result<Value> {
    let id = p.clip_id.context("Choose a clip")?;
    let rev = p.revision;
    let seq = p.content.sequences.get(&id);
    match name {
        "get_retarget_map" | "retarget_animation" => {
            use crate::production::transfer::Transfer;
            let mut merged = json!(Transfer::default());
            for (key, v) in a.as_object().context("Expected object")? {
                if merged.get(key).is_some() {
                    merged[key] = v.clone();
                }
            }
            let setup: Transfer = arguments(&merged)?;
            if name == "get_retarget_map" {
                let dest = setup.target_project(p)?;
                return Ok(
                    json!({"revision":rev,"mapping":setup.resolve(p.rig()?,dest.rig()?)?,"settings":setup}),
                );
            }
            let (out, map) = setup.build(p)?;
            let hits = if opt(a, "check_hits")?.unwrap_or(false) {
                Some(
                    out.weapon_report(out.attack().context("No combat track")?.clone(), 120)?
                        .hits,
                )
            } else {
                None
            };
            let path = opt::<String>(a, "path")?;
            if let Some(file) = &path {
                save(&out, std::path::Path::new(file))?;
            }
            Ok(
                json!({"revision":rev,"mapping":map,"duration_seconds":out.duration(),"path":path,"hits":hits,"combat":out.attack(),"props":out.content.props.len()}),
            )
        }
        "get_montage" => {
            let time = opt::<f32>(a, "time_seconds")?.unwrap_or(p.time);
            ensure!((0.0..=p.duration()).contains(&time), "Outside clip");
            let (combo, cancel) = seq.map(|s| s.gates(time)).unwrap_or_default();
            let plan = if let Some(s) = seq {
                s.plan.clone()
            } else {
                Plan::initial(p)?
            };
            Ok(
                json!({"revision":rev,"clip_id":id,"saved":seq.is_some(),"plan":plan,"sections":seq.map(|s|&s.sections),"combo_open":combo,"cancel_open":cancel}),
            )
        }
        "evaluate_combo" => {
            let s = seq.context("Open a built montage")?;
            let index = field(a, "section")?;
            let kind = field::<String>(a, "kind")?;
            let time = field(a, "time_seconds")?;
            let buffer = opt(a, "buffer_ms")?.unwrap_or(0.);
            Ok(json!({"revision":rev,"clip_id":id,"input":s.evaluate(index,&kind,time,buffer)?}))
        }
        "sample_root_motion" => {
            let live = opt(a, "live")?.unwrap_or(false);
            if let Some(s) = seq
                && !live
            {
                ensure!(
                    a.get("fps").is_none() && a.get("node_id").is_none(),
                    "Use live:true to select a node or resample"
                );
                return Ok(
                    json!({"revision":rev,"saved":true,"node_id":s.plan.root_id,"mode":s.plan.root_mode,"samples":s.trajectory}),
                );
            }
            let mut plan = Plan::initial(p)?;
            if let Some(n) = opt(a, "node_id")? {
                plan.root_id = n;
            }
            plan.fps = rate(a)?;
            let samples = crate::production::montage::measure(p, plan.root_id, plan.fps)?;
            Ok(json!({"revision":rev,"saved":false,"node_id":plan.root_id,"samples":samples}))
        }
        _ => {
            let plan = field::<Plan>(a, "plan")?;
            let out = plan.build(p)?;
            let s = &out.content.sequences[&0];
            let hits = if opt(a, "check_hits")?.unwrap_or(false) {
                let attack = out.attack().context("No combat track to scan")?;
                Some(out.weapon_report(attack.clone(), 120)?.hits)
            } else {
                None
            };
            let (distance, degrees) = crate::production::montage::seam(&out)?;
            let path = if name == "build_montage" {
                let path = field::<String>(a, "path")?;
                save(&out, std::path::Path::new(&path))?;
                Some(path)
            } else {
                None
            };
            Ok(
                json!({"revision":rev,"path":path,"duration_seconds":out.duration(),"sections":s.sections,"root_end":s.trajectory.last(),"samples":s.trajectory.len(),"combat":out.attack(),"hits":hits,"seam_m":distance,"seam_deg":degrees}),
            )
        }
    }
}
