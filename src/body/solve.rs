use super::*;
use crate::core::LocalTransform;

impl Body {
    pub fn orient(
        &self,
        rig: &Rig,
        state: &EditState,
        local: &mut [LocalTransform],
        world: &[Mat4],
        node: usize,
        t: f32,
    ) -> bool {
        let Some(c) = self.contact(node, t) else {
            return false;
        };
        let Some(q) = c.rotation else { return false };
        let parent = rig.nodes[node]
            .parent
            .map_or(Quat::IDENTITY, |id| rotation(world[id]));
        let original = Quat::from_array(local[node].rotation).normalize();
        let desired = original.slerp((parent.inverse() * q).normalize(), c.weight(t));
        let out = state.rules.get(&node).map_or(desired, |rule| {
            rule.constrain(
                Quat::from_array(rig.nodes[node].rest.rotation).normalize(),
                desired,
            )
        });
        local[node].rotation = out.normalize().to_array();
        true
    }

    // Project residuals back to the common ancestors, then resolve the constrained
    // limb chains. Support Y has priority over a high or unreachable hand target.
    pub fn adjust(&self, rig: &Rig, state: &EditState, t: f32, pose: &mut Pose) -> Result<bool> {
        let mut support = Vec3::ZERO;
        let mut planted = 0;
        let mut effort = Vec3::ZERO;
        let mut torque = Vec3::ZERO;
        let mut worst = 0f32;
        let mut count = 0;
        let pos = |i: usize| pose.world[i].w_axis.truncate();
        for r in &pose.ik {
            let Some(chain) = state.chains.iter().find(|c| c.id == r.chain_id) else {
                continue;
            };
            if !ancestor(rig, self.pelvis, chain.root_id) {
                continue;
            }
            let err = r.requested_position - r.achieved_position;
            if self.contact(chain.tip_id, t).is_some_and(|c| c.support) {
                planted += 1;
                if err.y.abs() > support.y.abs() {
                    support = err;
                }
                continue;
            }
            if err.length_squared() < 1e-10 {
                continue;
            }
            count += 1;
            worst = worst.max(err.length());
            effort += err;
            if let Some(spine) = self.spine.filter(|&s| ancestor(rig, s, chain.root_id)) {
                let lever = pos(chain.root_id) - pos(spine);
                torque += lever.cross(err) / lever.length_squared().max(0.01);
            }
        }
        if count > 0 {
            effort /= count as f32;
            torque /= count as f32;
        }
        let mut delta = effort * 0.42;
        if planted > 0 {
            delta.y = if support.y.abs() > 1e-6 {
                support.y * 1.02
            } else {
                delta.y.min(0.)
            };
            delta.x += support.x * 0.3;
            delta.z += support.z * 0.3;
        }
        if let Some(goal) = self.target(t) {
            let (com, _) = center(rig, state, pose);
            delta.x = (goal.x - com.x) * 0.90;
            delta.z = (goal.y - com.z) * 0.90;
        }
        let id = self.pelvis;
        let parent = rig.nodes[id]
            .parent
            .map_or(Mat4::IDENTITY, |i| pose.world[i]);
        let inv = parent.inverse();
        ensure!(inv.is_finite(), "Singular pelvis parent");
        let initial = parent.transform_point3(pose.authored[id].translation.into());
        let proposed = pos(id) - initial + delta.clamp_length_max(0.09);
        // Keep enough vertical travel to flex planted legs even at the horizontal limit.
        let new_pos = initial
            + if planted > 0 {
                let h = proposed.y.clamp(-self.travel_m, self.travel_m);
                let radius = (self.travel_m * self.travel_m - h * h).max(0.).sqrt();
                Vec3::Y * h + Vec3::new(proposed.x, 0., proposed.z).clamp_length_max(radius)
            } else {
                proposed.clamp_length_max(self.travel_m)
            };
        let mut changed = new_pos.distance_squared(pos(id)) > 1e-12;
        pose.local[id].translation = inv.transform_point3(new_pos).to_array();
        if let Some(s) = self.spine
            && worst > 0.00001
            && self.lean_deg > 0.
        {
            let parent = rig.nodes[s]
                .parent
                .map_or(Quat::IDENTITY, |id| rotation(pose.world[id]));
            let turn =
                Quat::from_scaled_axis((parent.inverse() * torque * 0.6).clamp_length_max(0.15));
            let current = Quat::from_array(pose.local[s].rotation).normalize();
            let base = Quat::from_array(pose.authored[s].rotation).normalize();
            let mut diff = (turn * current * base.inverse()).normalize();
            if diff.w < 0. {
                diff = -diff;
            }
            let limit = self.lean_deg.to_radians();
            let mut q =
                Quat::from_scaled_axis(diff.to_scaled_axis().clamp_length_max(limit)) * base;
            if let Some(rule) = state.rules.get(&s) {
                q = rule.constrain(Quat::from_array(rig.nodes[s].rest.rotation).normalize(), q);
            }
            changed |= (current.inverse() * q).xyz().length_squared() > 1e-11;
            pose.local[s].rotation = q.normalize().to_array();
        }
        Ok(changed)
    }
}
