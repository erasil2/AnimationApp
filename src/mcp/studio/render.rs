//! CPU orthographic preview. Uses the same skinned vertices and prop matrices as the viewport.
use super::*;
use crate::core::Pose;
use glam::Vec2;
use std::io::Write;

struct Triangle([Vec3; 3], Vec3);
fn geometry(p: &Project, pose: &Pose) -> Result<Vec<Triangle>> {
    let rig = p.rig()?;
    let mut result = Vec::new();
    let mut add = |points: &[Vec3], indices: &[[usize; 3]], color: [f32; 3]| {
        for t in indices {
            result.push(Triangle(t.map(|i| points[i]), color.into()));
        }
    };
    for s in &rig.surfaces {
        add(&rig.display_positions(s, pose), &s.triangles, s.color);
    }
    for prop in &p.content.props {
        let m = prop.matrix(rig, pose);
        for part in prop.parts.iter() {
            let points = part
                .vertices
                .iter()
                .map(|v| m.transform_point3(*v))
                .collect::<Vec<_>>();
            add(&points, &part.triangles, part.color);
        }
    }
    Ok(result)
}
struct Screen {
    n: usize,
    rgb: Vec<u8>,
    z: Vec<f32>,
}
impl Screen {
    fn paint(&mut self, x: usize, y: usize, v: Vec3) {
        if x < self.n && y < self.n {
            let i = (x + y * self.n) * 3;
            self.rgb[i..i + 3].copy_from_slice(&v.to_array().map(|v| v as u8));
        }
    }
    fn tri(&mut self, [a, b, c]: [Vec3; 3], color: Vec3) {
        let n = (b - a).cross(c - a);
        if n.z.abs() < 0.00001 {
            return;
        }
        let lo = a.min(b).min(c).floor().max(Vec3::ZERO);
        let hi = a.max(b).max(c).ceil().min(Vec3::splat(self.n as f32));
        let lit = color * (0.46 + 0.54 * n.normalize().dot(Vec3::new(-0.38, -0.65, 0.66)).abs());
        for y in lo.y as usize..hi.y as usize {
            for x in lo.x as usize..hi.x as usize {
                let d = Vec2::new(x as f32 + 0.5, y as f32 + 0.5) - a.truncate();
                let u = d.perp_dot((c - a).truncate()) / n.z;
                let v = (b - a).truncate().perp_dot(d) / n.z;
                if u < 0. || v < 0. || u + v > 1. {
                    continue;
                }
                let z = a.z + u * (b.z - a.z) + v * (c.z - a.z);
                let i = y * self.n + x;
                if z > self.z[i] {
                    self.z[i] = z;
                    self.paint(x, y, lit);
                }
            }
        }
    }
    fn line(&mut self, a: Vec3, b: Vec3, color: Vec3, r: i32) {
        let steps = (b - a).truncate().length().clamp(1., (self.n * 3) as f32) as usize;
        for k in 0..=steps {
            let v = a.lerp(b, k as f32 / steps as f32);
            if v.x < 0. || v.y < 0. || v.x >= self.n as f32 || v.y >= self.n as f32 {
                continue;
            }
            for y in -r..=r {
                for x in -r..=r {
                    if x * x + y * y <= r * r {
                        self.paint((v.x as i32 + x) as usize, (v.y as i32 + y) as usize, color);
                    }
                }
            }
        }
    }
}
pub(super) fn run(p: &Project, a: &Value, rev: u64) -> Result<Value> {
    let path = field::<String>(a, "path")?;
    let file = Path::new(&path);
    ensure!(
        file.is_absolute()
            && file
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("png"))
            && !file.try_exists()?,
        "Choose a new absolute PNG path"
    );
    let n = opt::<usize>(a, "size")?.unwrap_or(640);
    let Frame {
        rgb,
        contacts,
        ghost_times,
    } = draw(p, a, n, None)?;
    let mut tmp = tempfile::NamedTempFile::new_in(file.parent().context("Missing directory")?)?;
    {
        let mut encoder = png::Encoder::new(&mut tmp, n as u32, n as u32);
        encoder.set_color(png::ColorType::Rgb);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(&rgb)?;
        writer.finish()?;
    }
    tmp.flush()?;
    tmp.persist_noclobber(file)?;
    Ok(
        json!({"revision":rev,"path":path,"time_seconds":opt::<f32>(a,"time_seconds")?.unwrap_or(p.time),"size":n,"contacts":contacts,"ghost_times":ghost_times}),
    )
}

pub(super) struct Frame {
    pub rgb: Vec<u8>,
    contacts: Vec<crate::collision::Hit>,
    ghost_times: Vec<f32>,
}

fn orientation(a: &Value) -> Result<Quat> {
    let orient = match opt::<String>(a, "view")?.as_deref().unwrap_or("3d") {
        "front" => Quat::IDENTITY,
        "side" => Quat::from_rotation_y(-std::f32::consts::FRAC_PI_2),
        "top" => Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2),
        "3d" => Quat::from_rotation_x(-0.25) * Quat::from_rotation_y(0.80),
        _ => bail!("Unknown view"),
    };
    Ok(orient)
}

pub(super) fn expand(
    p: &Project,
    a: &Value,
    time: f32,
    lo: &mut Vec3,
    hi: &mut Vec3,
) -> Result<()> {
    let pose = p.pose(p.clip_id, time)?;
    let orient = orientation(a)?;
    let rig = p.rig()?;
    let mut add = |v: Vec3| {
        let v = orient * v;
        *lo = lo.min(v);
        *hi = hi.max(v);
    };
    for tri in geometry(p, &pose)? {
        for v in tri.0 {
            add(v);
        }
    }
    for (i, _) in rig.nodes.iter().enumerate().filter(|(_, n)| n.joint) {
        add(pose.world[i].w_axis.truncate());
        if opt(a, "hitboxes")?.unwrap_or(false)
            && (p.content.hitboxes.contains_key(&i)
                || p.content
                    .collisions
                    .values()
                    .any(|s| s.enabled && (s.part == i || s.targets.contains(&i))))
        {
            p.content.hull(rig, i, pose.world[i]).wire(|x, y| {
                add(x);
                add(y)
            });
        }
    }
    Ok(())
}

pub(super) fn draw(p: &Project, a: &Value, n: usize, fixed: Option<(Vec3, f32)>) -> Result<Frame> {
    let zoom = opt::<f32>(a, "zoom")?.unwrap_or(1.);
    ensure!(
        (128..=1536).contains(&n) && (0.1..=20.).contains(&zoom),
        "Invalid zoom or size"
    );
    let rig = p.rig()?;
    let time = opt(a, "time_seconds")?.unwrap_or(p.time);
    let pose = p.pose(p.clip_id, time)?;
    let camera = opt::<crate::cinema::CameraKey>(a, "cinema_camera")?;
    let orient = if let Some(c) = camera {
        c.orientation()
    } else {
        orientation(a)?
    };
    let mut ghosts = vec![];
    if opt(a, "ghosts")?.unwrap_or(false) {
        let keys = times(p)?;
        for t in [
            keys.iter().rev().find(|&&t| t < time - 1e-5),
            keys.iter().find(|&&t| t > time + 1e-5),
        ]
        .into_iter()
        .flatten()
        {
            ghosts.push((*t, geometry(p, &p.pose(p.clip_id, *t)?)?));
        }
    }
    let mesh = geometry(p, &pose)?;
    let mut lo = Vec3::splat(f32::INFINITY);
    let mut hi = -lo;
    for v in mesh
        .iter()
        .chain(ghosts.iter().flat_map(|g| g.1.iter()))
        .flat_map(|t| t.0)
        .chain(
            pose.world
                .iter()
                .enumerate()
                .filter(|(i, _)| rig.nodes[*i].joint)
                .map(|(_, m)| m.w_axis.truncate()),
        )
    {
        let v = orient * v;
        lo = lo.min(v);
        hi = hi.max(v);
    }
    let center = if let Some(i) = opt::<usize>(a, "focus_node")? {
        orient
            * pose
                .world
                .get(i)
                .context("Unknown focus node")?
                .w_axis
                .truncate()
    } else {
        (lo + hi) * 0.5
    };
    let scale = n as f32 * 0.84 * zoom / (hi - lo).truncate().max_element().max(0.001);
    let (center, scale) = camera
        .map(|k| (orient * k.center_m, n as f32 / k.height_m))
        .or(fixed)
        .unwrap_or((center, scale));
    let project = |v| {
        (orient * v - center) * Vec3::new(scale, -scale, -1.)
            + Vec3::new(n as f32 * 0.5, n as f32 * 0.5, 0.)
    };
    let mut screen = Screen {
        n,
        rgb: [19, 26, 37].repeat(n * n),
        z: vec![f32::NEG_INFINITY; n * n],
    };
    if camera.is_some()
        && let Some(attack) = p.attack().filter(|v| v.prop_id.is_some())
    {
        let length = opt::<f32>(a, "cinema_trail")?.unwrap_or(0.);
        if length > 0. && time > 0. {
            let mut last = None::<[Vec3; 2]>;
            let start = (time - length).max(0.);
            for i in 0..=10 {
                let u = i as f32 / 10.;
                let t = (start + (time - start) * u).min(time);
                let [h, b] = attack.blade(p, &p.pose(p.clip_id, t)?)?.map(project);
                let x = h.lerp(b, 0.16);
                if let Some([a0, b0]) = last {
                    let tint = Vec3::new(18., 32., 50.).lerp(Vec3::new(23., 186., 211.), u * u);
                    screen.tri([a0, b0, b], tint);
                    screen.tri([a0, b, x], tint);
                    screen.line(
                        b0,
                        b,
                        Vec3::new(27., 52., 74.).lerp(Vec3::new(134., 255., 249.), u),
                        1,
                    );
                }
                last = Some([x, b]);
            }
            screen.z.fill(f32::NEG_INFINITY);
        }
    }
    for (t, other) in &ghosts {
        for tri in other {
            screen.tri(
                tri.0.map(project),
                if *t < time {
                    Vec3::new(43., 94., 107.)
                } else {
                    Vec3::new(90., 74., 115.)
                },
            );
        }
        screen.z.fill(f32::NEG_INFINITY);
    }
    for tri in mesh {
        screen.tri(
            tri.0.map(project),
            tri.1.clamp(Vec3::ZERO, Vec3::ONE).powf(0.45) * 255.,
        );
    }
    let contacts = p.contacts_at(&pose);
    if opt(a, "bones")?.unwrap_or(true) {
        let point = |i: usize| project(pose.world[i].w_axis.truncate());
        for (i, node) in rig.nodes.iter().enumerate().filter(|(_, n)| n.joint) {
            let color = if contacts
                .iter()
                .any(|h| h.exceeded && (h.part == i || h.target == i))
            {
                Vec3::new(255., 73., 99.)
            } else {
                Vec3::new(54., 240., 216.)
            };
            if let Some(parent) = node.parent.filter(|&j| rig.nodes[j].joint) {
                screen.line(point(parent), point(i), Vec3::splat(20.), 2);
                screen.line(point(parent), point(i), color, 1);
            }
            screen.line(point(i), point(i), color, 4);
        }
    }
    if opt(a, "hitboxes")?.unwrap_or(false) {
        for (i, _) in rig.nodes.iter().enumerate().filter(|(_, n)| n.joint) {
            let enabled = p
                .content
                .collisions
                .values()
                .any(|s| s.enabled && (s.part == i || s.targets.contains(&i)));
            if !enabled && !p.content.hitboxes.contains_key(&i) {
                continue;
            }
            let over = contacts
                .iter()
                .any(|h| h.exceeded && (h.part == i || h.target == i));
            let ink = if over {
                Vec3::new(255., 73., 99.)
            } else if enabled {
                Vec3::new(52., 235., 203.)
            } else {
                Vec3::new(255., 188., 60.)
            };
            p.content
                .hull(rig, i, pose.world[i])
                .wire(|a, b| screen.line(project(a), project(b), ink, 1));
        }
    }
    if let Some(id) = opt::<usize>(a, "trace_node")? {
        ensure!(
            rig.nodes.get(id).is_some_and(|n| n.joint),
            "Unknown trace joint"
        );
        let (from, to) = bounds(p, a)?;
        let mut last = None;
        for k in 0..=96 {
            let t = if k == 96 {
                to
            } else {
                from + (to - from) * k as f32 / 96.
            };
            let v = project(p.pose(p.clip_id, t)?.world[id].w_axis.truncate());
            if let Some(prev) = last {
                screen.line(prev, v, Vec3::new(255., 192., 60.), 1);
            }
            last = Some(v);
        }
    }
    if let Some(id) = opt::<usize>(a, "axis_node")? {
        ensure!(
            rig.nodes.get(id).is_some_and(|n| n.joint),
            "Unknown axis joint"
        );
        let m = pose.world[id];
        let r = p.rule(id);
        let center = m.w_axis.truncate();
        let radius = n as f32 * 0.10 / scale;
        let origin = project(center);
        let mut dirs = [Vec3::ZERO; 3];
        for (i, color) in [
            Vec3::new(255., 83., 86.),
            Vec3::new(121., 241., 89.),
            Vec3::new(90., 148., 255.),
        ]
        .into_iter()
        .enumerate()
        {
            let d = m.transform_vector3(r.direction(i)).normalize_or_zero();
            dirs[i] = d;
            screen.line(
                origin,
                project(center + d * radius),
                color,
                if r.hinge == Some(i) { 3 } else { 1 },
            );
        }
        if let Some(i) = r.hinge.filter(|_| r.enabled) {
            let [lo, hi] = r.bounds[i];
            let mut prev = None;
            let axis = dirs[i];
            for k in 0..=48 {
                let t = (lo + (hi - lo) * k as f32 / 48.).to_radians();
                let pos = project(
                    center + Quat::from_axis_angle(axis, t) * dirs[(i + 1) % 3] * radius * 0.8,
                );
                if let Some(a) = prev {
                    screen.line(a, pos, Vec3::new(255., 210., 93.), 1);
                }
                prev = Some(pos);
            }
        }
    }
    if opt(a, "balance")?.unwrap_or(false) {
        let b = crate::body::balance(rig, &p.content, p.clip_id, time, &pose);
        b.lines(|x, y, c, r| {
            screen.line(
                project(x),
                project(y),
                Vec3::from_array(c.map(f32::from)),
                r,
            )
        });
    }
    Ok(Frame {
        rgb: screen.rgb,
        contacts,
        ghost_times: ghosts.iter().map(|g| g.0).collect(),
    })
}
