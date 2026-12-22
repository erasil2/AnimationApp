//! Separating planes for a pair containing at least one solid ellipsoid.
//! A hull is the affine image of either a unit ball or a unit cube.
use super::{EPS, Hull};
use glam::{DMat3, DVec3, Mat3, Vec3};

fn matrix(h: &Hull) -> DMat3 {
    Mat3::from_cols_array_2d(&h.edges.map(|v| v.to_array())).as_dmat3()
}

// Project onto a parallelepiped in the ellipsoid's unit-ball space.
// A closest feature is either a face interior or one of the 12 finite edges.
fn closest_box(m: DMat3, p: DVec3) -> DVec3 {
    let inv = m.inverse();
    let local = inv * p;
    if local.abs().max_element() <= 1. {
        return p;
    }
    let mut closest = m * local.clamp(DVec3::NEG_ONE, DVec3::ONE);
    let mut best = closest.distance_squared(p);
    let mut check = |q: DVec3| {
        let dist = q.distance_squared(p);
        if dist < best {
            closest = q;
            best = dist;
        }
    };
    for i in 0..3 {
        let n = inv.row(i);
        let face = p - n * ((local[i] - local[i].signum()) / n.length_squared());
        if (inv * face).abs().max_element() <= 1. + 1e-10 {
            check(face);
        }
        let v = m.col(i);
        for a in [-1., 1.] {
            for b in [-1., 1.] {
                let center = m.col((i + 1) % 3) * a + m.col((i + 2) % 3) * b;
                let t = v.dot(p - center) / v.length_squared();
                check(center + v * t.clamp(-1., 1.));
            }
        }
    }
    closest
}

// Return a separating normal if disjoint, or a candidate contact normal.
// The sum of two ellipsoids along the line of centres has a common supporting
// plane. Solve for its normal by bisecting the support-radius ratio.
fn radial(a: &Hull, b: &Hull, d: Vec3) -> Vec3 {
    if d.length_squared() < 1e-20 {
        return Vec3::ZERO;
    }
    let (ball, other) = if a.round { (a, b) } else { (b, a) };
    let m = matrix(ball);
    let k = matrix(other);
    let delta = d.as_dvec3();
    let n = if other.round {
        let x = m * m.transpose();
        let y = k * k.transpose();
        let (mut lo, mut hi) = (0., 1.);
        let mut axis = DVec3::ZERO;
        for _ in 0..26 {
            let t = (lo + hi) * 0.5;
            axis = (x * (1. - t) + y * t).inverse() * delta;
            if (1. - t) * (1. - t) * axis.dot(x * axis) > t * t * axis.dot(y * axis) {
                lo = t;
            } else {
                hi = t;
            }
        }
        axis
    } else {
        let inv = m.inverse();
        let p = inv * delta;
        inv.transpose() * (p - closest_box(inv * k, p))
    };
    n.normalize_or_zero().as_vec3()
}

fn gap(a: &Hull, b: &Hull, d: Vec3, n: Vec3) -> f32 {
    a.radius(n) + b.radius(n) - d.dot(n)
}
pub(super) fn sweep_possible(a: &Hull, b: &Hull, d: Vec3, end: Vec3, travel: f32) -> bool {
    // If either endpoint already intersects it is handled by the sample test.
    // Otherwise a separating plane for the full chord rules out even a graze.
    for (p, q) in [(d, end), (end, d)] {
        let n = radial(a, b, p);
        if n == Vec3::ZERO || gap(a, b, p, n) > EPS {
            return false;
        }
        if gap(a, b, q, n) <= EPS {
            return false;
        }
    }
    travel > EPS
}

pub(super) fn contact(a: &Hull, b: &Hull, d: Vec3, dir: Vec3) -> Option<(f32, Vec3)> {
    // Cheap rejection also covers most distant pairs in a clip.
    let center = d.normalize_or_zero();
    if center != Vec3::ZERO && gap(a, b, d, center) <= EPS {
        return None;
    }
    let radial_axis = radial(a, b, d);
    if radial_axis != Vec3::ZERO && gap(a, b, d, radial_axis) <= EPS {
        return None;
    }
    let mut best = f32::INFINITY;
    let mut normal = Vec3::X;
    for axis in a
        .normals()
        .into_iter()
        .chain(b.normals())
        .chain([center, radial_axis])
    {
        let Some(mut n) = axis.try_normalize() else {
            continue;
        };
        if n.dot(d) < 0. {
            n = -n;
        }
        let depth = gap(a, b, d, n);
        if depth <= EPS {
            return None;
        }
        if depth < best {
            best = depth;
            normal = n;
        }
    }
    if dir != Vec3::ZERO {
        // Trace the reverse ray from an outside supporting plane to first contact.
        // Each separator clips the previous upper bound on travel.
        let mut t = gap(a, b, d, -dir);
        let mut entry = -dir;
        for _ in 0..32 {
            let n = radial(a, b, d - dir * t);
            if n == Vec3::ZERO || n.dot(dir) >= -1e-8 {
                break;
            }
            let next = gap(a, b, d, n) / -n.dot(dir);
            if next <= EPS {
                return None;
            }
            if next >= t {
                break;
            }
            entry = n;
            let done = t - next < EPS * 0.25;
            t = next;
            if done {
                break;
            }
        }
        return Some((t, entry));
    }
    // Refine the least translation normal on the unit sphere for static or
    // rotating contact. The radial plane alone is not nearest on a long bone.
    let mut step = 0.5;
    for _ in 0..24 {
        let base = normal;
        let u = base.any_orthonormal_vector() * step;
        let v = base.cross(u);
        for tangent in [u, -u, v, -v, u + v, u - v, v - u, -v - u] {
            let n = (base + tangent).normalize();
            let depth = gap(a, b, d, n);
            if depth <= EPS {
                return None;
            }
            if depth < best {
                normal = n;
                best = depth;
            }
        }
        if normal == base {
            step *= 0.5;
        }
        if step < 0.0001 {
            break;
        }
    }
    Some((best, normal))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collision::{Pair, STUD};
    fn solid(half: Vec3, round: bool) -> Hull {
        Hull {
            center: Vec3::ZERO,
            edges: [Vec3::X * half.x, Vec3::Y * half.y, Vec3::Z * half.z],
            round,
        }
    }
    #[test]
    fn hitbox_round_corners_and_ray_depth() {
        let sphere = solid(Vec3::splat(0.5), true);
        let cube = solid(Vec3::splat(0.5), false);
        let clear = Vec3::new(0.9, 0.9, 0.);
        assert!(contact(&sphere, &cube, clear, Vec3::ZERO).is_none());
        assert!(contact(&sphere, &sphere, clear, Vec3::ZERO).is_none());
        assert!(contact(&sphere, &cube, Vec3::X, Vec3::ZERO).is_none());
        let mut a = cube;
        a.center = clear;
        let pair = Pair {
            a: 0,
            b: 1,
            limit: 20.,
        };
        assert!(pair.test(&vec![a, cube], Vec3::ZERO).is_some());
        let d = Vec3::new(0.8, 0.8, 0.);
        for (a, b) in [(cube, sphere), (sphere, cube)] {
            let (penetration, n) = contact(&a, &b, d, Vec3::ZERO).unwrap();
            assert!(
                (penetration - (0.5 - 0.3 * 2f32.sqrt())).abs() < 1e-5,
                "{penetration}"
            );
            assert!(n.dot(d.normalize()) > 0.999);
            let (ray, _) = contact(&a, &b, d, Vec3::NEG_X).unwrap();
            assert!((ray - 0.1).abs() < 1e-5, "{ray}");
        }
        let oval = solid(Vec3::new(1., 0.5, 0.3), true);
        let mut other = oval;
        other.center = Vec3::new(1., 0.6, 0.);
        let hit = pair.test(&vec![other, oval], Vec3::NEG_X).unwrap();
        assert!(
            (hit.depth_studs * STUD - 0.6).abs() < 1e-5,
            "{}",
            hit.depth_studs
        );
        assert!((hit.percent - 30.).abs() < 0.001 && hit.exceeded);
        other.center.x = 1.2;
        assert!(!pair.test(&vec![other, oval], Vec3::NEG_X).unwrap().exceeded);
    }

    #[test]
    fn hitbox_rotated_ellipsoids_and_grazing_sweep() {
        let a = solid(Vec3::new(0.13, 0.9, 0.08), true);
        let mut b = solid(Vec3::new(0.4, 0.07, 0.31), true);
        b.edges = b.edges.map(|e| glam::Quat::from_rotation_z(0.56) * e);
        let n = Vec3::new(0.33, 0.71, -0.64).normalize();
        let surface = |h: &Hull| h.edges.iter().map(|v| *v * n.dot(*v)).sum::<Vec3>() / h.radius(n);
        let touch = surface(&a) + surface(&b);
        assert!(contact(&a, &b, touch + n * 0.0001, Vec3::ZERO).is_none());
        let (depth, normal) = contact(&a, &b, touch - n * 0.0001, Vec3::ZERO).unwrap();
        assert!((depth - 0.0001).abs() < 2e-6 && normal.dot(n) > 0.999);
        let tangent = n.any_orthonormal_vector();
        let start = touch - n * 0.0001 - tangent * 0.05;
        let end = touch - n * 0.0001 + tangent * 0.05;
        assert!(sweep_possible(&a, &b, start, end, 0.1));
    }
}
