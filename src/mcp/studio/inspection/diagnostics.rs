use super::*;
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn angle(a: Quat, b: Quat) -> f32 {
    let delta = a.inverse() * b;
    2. * delta.xyz().length().atan2(delta.w.abs()).to_degrees()
}
fn limit(a: &Value, key: &str, default: f32) -> Result<f32> {
    let n = opt::<f32>(a, key)?.unwrap_or(default);
    ensure!(n.is_finite() && n > 0., "Invalid threshold: {key}");
    Ok(n)
}

pub(super) fn analyze(
    p: &Project,
    a: &Value,
    out: &mut Value,
    start: f32,
    end: f32,
    fps: u32,
) -> Result<()> {
    let count = frame_count(start, end, fps);
    let rig = p.rig()?;
    ensure!(
        count <= 12000 && rig.nodes.len().saturating_mul(count) <= 4_000_000,
        "Use a shorter range or lower fps"
    );
    let speed = limit(a, "max_speed_m_s", 12.)?;
    let turn = limit(a, "max_turn_deg_s", 1080.)?;
    let drift = limit(a, "drift_m", 0.015)?;
    let ik = limit(a, "ik_tolerance_m", 0.01)?;
    let looped = opt::<bool>(a, "looped")?.unwrap_or(false);
    let pinned = opt::<BTreeSet<usize>>(a, "planted_nodes")?.unwrap_or_default();
    ensure!(
        pinned
            .iter()
            .all(|&i| rig.nodes.get(i).is_some_and(|n| n.joint)),
        "Unknown planted joint"
    );
    let first = p.pose(p.clip_id, start)?;
    let mut prev = None;
    let mut velocity = vec![Vec3::ZERO; rig.nodes.len()];
    let mut reversals = vec![0u32; rig.nodes.len()];
    let mut peaks = BTreeMap::new();
    let mut last = start;
    let mut peak_speed = 0f32;
    let mut peak_turn = 0f32;
    for i in 0..=count {
        let t = if i == count {
            end
        } else {
            (start + i as f32 / fps as f32).min(end)
        };
        let dt = t - last;
        let pose = p.pose(p.clip_id, t)?;
        let mut note = |kind: &'static str, id: usize, value: f32, threshold: f32, unit: &str| {
            if value <= threshold {
                return;
            }
            let entry = peaks.entry((kind, id)).or_insert((0f32, Value::Null));
            if value > entry.0 {
                *entry = (
                    value,
                    json!({"type":kind,"severity":if kind=="joint_limit"{"error"}else{"review"},"node_id":id,"bone":rig.nodes[id].name,"time_seconds":t,"frame":t*fps as f32,"value":value,"threshold":threshold,"unit":unit}),
                );
            }
        };
        for (id, node) in rig.nodes.iter().enumerate().filter(|(_, n)| n.joint) {
            let point = |s: &crate::core::Pose| s.world[id].w_axis.truncate();
            let q = |s: &crate::core::Pose| Quat::from_array(s.local[id].rotation).normalize();
            let shift = point(&pose).distance(point(&first));
            if pinned.contains(&id) {
                note("contact_drift", id, shift, drift, "m");
            }
            if looped && i == count {
                note("loop_position", id, shift, drift, "m");
                note("loop_rotation", id, angle(q(&first), q(&pose)), 1., "deg");
            }
            if let Some(rule) = p.content.rules.get(&id).filter(|r| r.enabled) {
                let expected =
                    rule.constrain(Quat::from_array(node.rest.rotation).normalize(), q(&pose));
                note("joint_limit", id, angle(q(&pose), expected), 0.1, "deg");
            }
            if let Some(old) = &prev
                && dt > 0.000001
            {
                let v = (point(&pose) - point(old)) / dt;
                let spin = angle(q(old), q(&pose)) / dt;
                peak_turn = peak_turn.max(spin);
                peak_speed = peak_speed.max(v.length());
                note("speed", id, v.length(), speed, "m/s");
                note("turn_rate", id, spin, turn, "deg/s");
                let u = velocity[id];
                if v.length() > 0.05
                    && u.length() > 0.05
                    && v.normalize().dot(u.normalize()) < -0.75
                {
                    reversals[id] += 1;
                    note("jitter", id, reversals[id] as f32, 1., "reversals");
                } else {
                    reversals[id] = 0;
                }
                velocity[id] = v;
            }
        }
        if p.clip_id
            .and_then(|i| p.content.bodies.get(&i))
            .is_some_and(|b| b.enabled)
        {
            let b = crate::body::balance(rig, &p.content, p.clip_id, t, &pose);
            let root = p.content.bodies[&p.clip_id.unwrap()].pelvis;
            if let Some(d) = b.target_error_m {
                note("weight_shift", root, d, 0.01, "m");
            }
            if let Some(m) = b.margin_m {
                note("outside_support", root, -m, 0., "m");
            }
            for c in b.contacts {
                note("anchor_error", c.node_id, c.residual_m, 0.005, "m");
                if let Some(deg) = c.rotation_error_deg {
                    note("anchor_rotation", c.node_id, deg, 1., "deg");
                }
            }
        }
        for r in &pose.ik {
            if let Some(c) = p.content.chains.iter().find(|c| c.id == r.chain_id) {
                note("ik_residual", c.tip_id, r.residual_meters, ik, "m");
            }
        }
        last = t;
        prev = Some(pose);
    }
    let mut issues: Vec<Value> = peaks.into_values().map(|(_, i)| i).collect();
    let intervals =
        p.export_snapshot()?
            .scan(p.clip_id.context("Select a clip")?, start, end, fps)?;
    for interval in intervals.iter().filter(|i| i.hit.exceeded) {
        let h = interval.hit;
        issues.push(json!({"type":"collision","severity":"error","time_seconds":interval.time_seconds,"frame":interval.time_seconds*fps as f32,"start":interval.start,"end":interval.end,"node_id":h.part,"bone":rig.nodes[h.part].name,"target":rig.nodes[h.target].name,"value":h.percent,"threshold":h.limit_percent,"unit":"%","depth_studs":h.depth_studs,"limit_studs":h.limit_studs}));
    }
    issues.sort_by(|a, b| {
        a["time_seconds"]
            .as_f64()
            .partial_cmp(&b["time_seconds"].as_f64())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    out["issue_count"] = json!(issues.len());
    out["errors"] = json!(issues.iter().filter(|i| i["severity"] == "error").count());
    out["truncated"] = json!(issues.len() > 512);
    issues.truncate(512);
    out["issues"] = json!(issues);
    out["collision_checks_enabled"] = json!(p.content.collisions_on());
    out["contact_intervals"] = json!(intervals.len());
    out["samples"] = json!(count + 1);
    out["peak_speed_m_s"] = json!(peak_speed);
    out["peak_turn_deg_s"] = json!(peak_turn);
    out["looped"] = json!(looped);
    out["planted_nodes"] = json!(pinned);
    Ok(())
}
