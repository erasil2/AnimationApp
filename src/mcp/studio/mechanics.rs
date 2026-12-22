use super::*;
use crate::body::{Change, ContactRequest};

pub(super) fn report(p: &Project, t: f32) -> Result<Value> {
    let rig = p.rig()?;
    let nodes=rig.nodes.iter().enumerate().filter(|(_,n)|n.joint).map(|(i,n)|json!({"node_id":i,"name":n.name,"mass_kg":crate::body::mass(rig,&p.content,i)})).collect::<Vec<_>>();
    let props=p.content.props.iter().enumerate().map(|(i,v)|json!({"prop_id":i,"name":v.name,"mass_kg":v.mass_kg,"center_local_m":v.mass_center})).collect::<Vec<_>>();
    let tips = p
        .content
        .chains
        .iter()
        .filter(|c| c.enabled)
        .map(|c| c.tip_id)
        .collect::<Vec<_>>();
    Ok(
        json!({"revision":p.revision,"clip_id":p.clip_id,"balance":p.balance(t)?,"config":p.body_config(),"joints":nodes,"props":props,"ik_tips":tips}),
    )
}

pub(super) fn run(p: &mut Project, name: &str, a: &Value) -> Result<Value> {
    let edit = match name {
        "get_body_mechanics" => return report(p, opt(a, "time_seconds")?.unwrap_or(p.time)),
        "set_full_body_ik" => Change::Setup {
            enabled: field(a, "enabled")?,
            pelvis: opt(a, "pelvis_id")?,
            spine: opt(a, "spine_id")?,
            travel: opt(a, "travel_m")?,
            lean: opt(a, "lean_deg")?,
        },
        "set_body_mass" => Change::Mass {
            node: opt(a, "node_id")?,
            prop: opt(a, "prop_id")?,
            kg: field(a, "mass_kg")?,
            center: opt(a, "center_local_m")?,
        },
        "set_body_contact" => {
            let mut v = a.clone();
            v.as_object_mut().unwrap().remove("revision");
            let req: ContactRequest = arguments(&v)?;
            ensure!(
                req.remove || a.get("to_seconds").is_some(),
                "Set to_seconds"
            );
            Change::Contact(req)
        }
        "set_weight_shift" => Change::Shift {
            time: field(a, "time_seconds")?,
            point: opt(a, "target_xz_m")?,
            between: opt(a, "supports")?,
            fraction: opt(a, "fraction")?,
            remove: opt(a, "remove")?.unwrap_or(false),
        },
        _ => bail!("Unknown mechanics operation"),
    };
    p.change_body(field(a, "revision")?, edit)?;
    report(p, p.time)
}

pub(super) fn scan(p: &Project, a: &Value) -> Result<Value> {
    let (from, to) = bounds(p, a)?;
    let fps = rate(a)?;
    let n = super::inspection::frame_count(from, to, fps);
    ensure!(
        n <= 3600 && p.rig()?.nodes.len().saturating_mul(n) <= 2_000_000,
        "Shorten interval"
    );
    let mut times: Vec<_> = (0..=n)
        .map(|i| {
            if i == n {
                to
            } else {
                (from + i as f32 / fps as f32).min(to)
            }
        })
        .collect();
    if let Some(b) = p.body_config().filter(|b| b.enabled) {
        for c in &b.contacts {
            times.extend([c.from_seconds, c.to_seconds]);
        }
        times.extend(b.shifts.iter().map(|s| s.time_seconds));
    }
    times.retain(|t| *t >= from && *t <= to);
    times.sort_by(f32::total_cmp);
    times.dedup();
    ensure!(times.len() <= 7200, "Shorten interval");
    let (mut max_error, mut max_rotation, mut max_shift) = (0f32, 0f32, 0f32);
    let mut unstable = 0;
    let mut no_support = 0;
    let mut issues = Vec::new();
    let mut samples = Vec::new();
    for t in times {
        let b = p.balance(t)?;
        for c in &b.contacts {
            let rot = c.rotation_error_deg.unwrap_or(0.);
            max_error = max_error.max(c.residual_m);
            max_rotation = max_rotation.max(rot);
            if c.residual_m > 0.005 || rot > 1. {
                issues.push(json!({"type":"contact","node_id":c.node_id,"time_seconds":t,"residual_m":c.residual_m,"rotation_error_deg":rot}));
            }
        }
        if b.margin_m.is_some_and(|m| m < 0.) {
            unstable += 1;
            issues.push(json!({"type":"outside_support","time_seconds":t,"margin_m":b.margin_m}));
        }
        if b.margin_m.is_none() {
            no_support += 1;
        }
        max_shift = max_shift.max(b.target_error_m.unwrap_or_default());
        if b.target_error_m.is_some_and(|v| v > 0.01) {
            issues.push(
                json!({"type":"weight_shift","time_seconds":t,"residual_m":b.target_error_m}),
            );
        }
        samples.push(b);
    }
    let total = issues.len();
    issues.truncate(256);
    let detail = opt::<bool>(a, "include_samples")?.unwrap_or(false);
    ensure!(
        !detail || samples.len() <= 600,
        "Use a shorter interval for detailed samples"
    );
    Ok(
        json!({"revision":p.revision,"clip_id":p.clip_id,"sample_count":samples.len(),"max_contact_error_m":max_error,"max_rotation_error_deg":max_rotation,"max_target_error_m":max_shift,"outside_support_samples":unstable,"no_support_samples":no_support,"issues":issues,"issue_count":total,"truncated":total>256,"samples":detail.then_some(samples)}),
    )
}
