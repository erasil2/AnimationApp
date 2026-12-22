use super::*;
use crate::keys::KeyOperation;

fn sample() -> Viewer {
    let project = Arc::new(SharedProject::default());
    let path = Path::new("examples/demo-rig.glb");
    project
        .write()
        .unwrap()
        .load(Rig::import(path).unwrap(), None, path);
    Viewer::new(project, false)
}
#[test]
fn open_preserves_unsaved_clip() {
    let mut viewer = sample();
    let shared = viewer.project.clone();
    let revision = shared.read().unwrap().revision;
    shared
        .write()
        .unwrap()
        .create_clip(revision, "My work".into(), 1.0)
        .unwrap();
    viewer.open(Path::new("examples/creature-controls.animproj"));
    let p = shared.read().unwrap();
    assert!(p.dirty && p.content.clips.iter().any(|c| c.name == "My work"));
}
#[test]
fn move_follows_key() {
    let viewer = sample();
    let mut p = viewer.project.write().unwrap();
    let revision = p.revision;
    let track = &p.content.clips[0].tracks[0];
    let op = KeyOperation::Move {
        node_id: track.node,
        time_seconds: track.times[0],
        to_seconds: 0.12345,
    };
    Action::Keys(0, op).apply(&mut p, revision).unwrap();
    assert_eq!(p.time, 0.12345);
}
use egui::{Event, Key, Modifiers};

struct Window {
    app: Viewer,
    ctx: egui::Context,
    size: Vec2,
    labels: Vec<(String, Pos2)>,
}
impl Window {
    fn new(app: Viewer, size: [f32; 2]) -> Self {
        let ctx = egui::Context::default();
        configure_style(&ctx);
        let mut w = Self {
            app,
            ctx,
            size: size.into(),
            labels: vec![],
        };
        w.settle();
        w
    }
    fn settle(&mut self) {
        self.frame(vec![]);
        self.frame(vec![]);
    }
    fn frame(&mut self, events: Vec<Event>) {
        self.raw(egui::RawInput {
            events,
            ..Default::default()
        });
    }
    fn raw(&mut self, mut raw: egui::RawInput) -> egui::FullOutput {
        let screen = Rect::from_min_size(Pos2::ZERO, self.size);
        raw.screen_rect = Some(screen);
        let out = self.ctx.run(raw, |ctx| self.app.ui(ctx));
        self.labels = out
            .shapes
            .iter()
            .filter_map(|s| {
                if let egui::Shape::Text(t) = &s.shape {
                    let center = t.pos + t.galley.size() * 0.5;
                    if screen.contains(center) && s.clip_rect.contains(center) {
                        return Some((t.galley.text().to_owned(), center));
                    }
                }
                None
            })
            .collect();
        out
    }
    fn pos(&self, label: &str) -> Pos2 {
        self.labels
            .iter()
            .find(|(s, _)| s == label)
            .unwrap_or_else(|| panic!("Missing {label}: {:?}", self.labels))
            .1
    }
    fn key(&mut self, key: Key, modifiers: Modifiers) {
        for pressed in [true, false] {
            self.raw(egui::RawInput {
                modifiers,
                events: vec![Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers,
                }],
                ..Default::default()
            });
        }
    }
    fn drag(&mut self, from: Pos2, to: Pos2) {
        self.frame(vec![Event::PointerMoved(from)]);
        for (pos, pressed) in [(from, true), (to, false)] {
            self.frame(vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    pressed,
                    button: egui::PointerButton::Primary,
                    modifiers: Modifiers::NONE,
                },
            ]);
            if pressed && from != to {
                self.frame(vec![Event::PointerMoved(to)]);
            }
        }
        self.settle();
    }
    fn click(&mut self, label: &str) {
        let pos = self.pos(label);
        self.drag(pos, pos);
    }
    fn wait_import(&mut self) {
        for _ in 0..100 {
            if !self.app.blocked() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
            self.frame(vec![]);
        }
        panic!("Import still blocked");
    }
}
#[test]
fn demo_search_play_and_export_at_both_window_sizes() {
    for size in [[680., 480.], [1180., 760.]] {
        let mut w = Window::new(Viewer::new(Arc::default(), false), size);
        w.click("Try the demo rig");
        for item in [
            "Open…",
            "Save",
            "Save as…",
            "Export…",
            "Fit view",
            "Rig",
            "Инструменты",
            "Play",
            "Next key",
            "Limb IK",
            "Creature",
            "Tracers",
        ] {
            w.pos(item);
        }
        w.click("Play");
        assert!(w.app.project.read().unwrap().playing);
        w.key(Key::Space, Modifiers::NONE);
        assert!(!w.app.project.read().unwrap().playing);
        w.key(Key::F, Modifiers::COMMAND);
        w.frame(vec![Event::Text("not-a-joint".into())]);
        w.pos("No matching joints. Try a shorter name.");
        w.click("Clear");
        assert_eq!(w.app.filter, "");
        w.key(Key::F, Modifiers::COMMAND);
        w.frame(vec![Event::Text("hand.l".into())]);
        w.key(Key::Space, Modifiers::NONE);
        assert!(!w.app.project.read().unwrap().playing);
        w.key(Key::Enter, Modifiers::NONE);
        w.settle();
        let selected = w.app.selected.unwrap();
        assert_eq!(
            w.app.project.read().unwrap().rig().unwrap().nodes[selected].name,
            "Hand.L"
        );
        w.click("Limb IK");
        w.click("Add IK for selected joint");
        assert_eq!(w.app.project.read().unwrap().content.chains.len(), 1);
        w.key(Key::Z, Modifiers::COMMAND);
        assert!(w.app.project.read().unwrap().content.chains.is_empty());
        w.key(Key::Y, Modifiers::COMMAND);
        assert_eq!(w.app.project.read().unwrap().content.chains.len(), 1);
        w.click("Export…");
        w.click("Clear clips");
        w.pos("Select at least one clip.");
        w.click("Current only");
        w.pos("Choose an output folder.");
    }
}

#[test]
fn drop_cancel_close_and_failed_save_keep_changes() {
    let mut w = Window::new(sample(), [680., 480.]);
    w.click("Set pose key");
    assert!(w.app.project.read().unwrap().dirty);
    let original = w.app.project.read().unwrap().source;
    w.raw(egui::RawInput {
        dropped_files: vec![egui::DroppedFile {
            path: Some("examples/creature-controls.animproj".into()),
            ..Default::default()
        }],
        ..Default::default()
    });
    w.settle();
    w.click("Cancel");
    assert_eq!(original, w.app.project.read().unwrap().source);
    let mut raw = egui::RawInput::default();
    raw.viewports
        .get_mut(&egui::ViewportId::ROOT)
        .unwrap()
        .events
        .push(egui::ViewportEvent::Close);
    let out = w.raw(raw);
    assert!(
        out.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .iter()
            .any(|c| matches!(c, egui::ViewportCommand::CancelClose))
    );
    w.settle();
    let dir = tempfile::tempdir().unwrap();
    w.app.project.write().unwrap().path = Some(dir.path().join("missing/file.animproj"));
    w.click("Save changes");
    assert!(w.app.error.as_deref().unwrap().starts_with("Save failed"));
    assert!(w.app.project.read().unwrap().dirty);
    w.click("Dismiss");
    w.app.open(Path::new("examples/creature-controls.animproj"));
    w.settle();
    w.click("Discard");
    w.wait_import();
    assert_ne!(original, w.app.project.read().unwrap().source);
    assert!(!w.app.project.read().unwrap().content.appendages.is_empty());
}
#[test]
fn failed_or_stale_import_preserves_current_rig() {
    let mut w = Window::new(sample(), [1180., 760.]);
    let original = w.app.project.read().unwrap().source;
    w.app.open(Path::new("examples/missing.animproj"));
    w.wait_import();
    assert!(w.app.error.as_deref().unwrap().starts_with("Open failed"));
    w.app.open(Path::new("examples/creature-controls.animproj"));
    {
        let mut p = w.app.project.write().unwrap();
        let rev = p.revision;
        p.create_clip(rev, "From MCP".into(), 2.).unwrap();
    }
    w.wait_import();
    assert!(
        w.app
            .error
            .as_deref()
            .unwrap()
            .contains("changed during import")
    );
    let p = w.app.project.read().unwrap();
    assert_eq!(original, p.source);
    assert!(p.dirty);
}

#[test]
fn preview_is_explicit_and_saved_as_a_key() {
    let mut w = Window::new(sample(), [1180., 760.]);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("draft.animproj");
    w.app.project.write().unwrap().save(&path).unwrap();
    let start = w
        .labels
        .iter()
        .find(|(s, _)| s.starts_with("X "))
        .unwrap_or_else(|| panic!("{:?}", w.labels))
        .1;
    w.drag(start, start + Vec2::new(24., 0.));
    w.pos("Pose preview");
    assert!(w.app.project.read().unwrap().has_window_preview());
    let node = w.app.selected.unwrap();
    let expected = w
        .app
        .editor
        .preview(&w.app.project.read().unwrap(), Some(node))
        .local
        .unwrap()
        .translation
        .unwrap();
    w.click("Play");
    assert!(!w.app.project.read().unwrap().playing);
    w.key(Key::S, Modifiers::COMMAND);
    w.settle();
    w.click("Cancel");
    w.pos("Pose preview");
    w.click("Save");
    w.click("Apply & save");
    assert!(!w.app.project.read().unwrap().dirty);
    assert!(!w.app.project.read().unwrap().has_window_preview());
    let (rig, state) = project_file::open(&path).unwrap();
    let mut restored = Project::default();
    restored.load(rig, state, &path);
    assert_eq!(
        restored.pose(Some(0), 0.).unwrap().authored[node].translation,
        expected
    );
}

#[test]
fn undo_redo_return_to_the_saved_state() {
    let viewer = sample();
    let mut lock = viewer.project.write().unwrap();
    let p = &mut *lock;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("saved.animproj");
    p.save(&file).unwrap();
    p.create_clip(p.revision, "A".into(), 1.).unwrap();
    p.history(p.revision, false).unwrap();
    assert!(!p.dirty, "Undoing to the saved state should clear Unsaved");
    p.history(p.revision, true).unwrap();
    assert!(p.dirty);
    p.save(&file).unwrap();
    p.history(p.revision, false).unwrap();
    assert!(p.dirty);
    p.history(p.revision, true).unwrap();
    assert!(!p.dirty);
    p.history(p.revision, false).unwrap();
    p.create_clip(p.revision, "B".into(), 1.).unwrap();
    assert!(p.dirty);
    assert!(!p.can_redo());
}
#[test]
fn timeline_uses_exact_key_times_and_snaps_on_click() {
    let mut w = Window::new(sample(), [680., 480.]);
    let time = 0.12345678;
    let (node, duration) = {
        let mut p = w.app.project.write().unwrap();
        let node = p.content.clips[0].tracks[0].node;
        let rev = p.revision;
        let op = KeyOperation::Move {
            node_id: node,
            time_seconds: p.content.clips[0].tracks[0].times[0],
            to_seconds: time,
        };
        p.edit_keys(rev, 0, vec![op]).unwrap();
        (node, p.duration())
    };
    w.app.selected = Some(node);
    w.settle();
    w.key(Key::ArrowRight, Modifiers::NONE);
    assert_eq!(w.app.project.read().unwrap().time, time);
    w.click("Next key");
    assert!(w.app.project.read().unwrap().time > time);
    w.click("Prev key");
    assert_eq!(w.app.project.read().unwrap().time, time);
    let out = w.raw(egui::RawInput::default());
    let rect = out
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::LineSegment { points, stroke }
                if stroke.width == 4. && points[1].x - points[0].x > 500. =>
            {
                Some(Rect::from_two_pos(points[0], points[1]))
            }
            _ => None,
        })
        .unwrap();
    let end = rect.right_center();
    w.drag(end, end);
    assert_eq!(w.app.project.read().unwrap().time, duration);
    let point = rect.left_center() + Vec2::new(time / duration * rect.width() + 2., 0.);
    w.drag(point, point);
    assert_eq!(w.app.project.read().unwrap().time, time);
}

#[test]
fn creature_keys_follow_the_active_controller_and_move() {
    let mut w = Window::new(Viewer::new(Arc::default(), false), [1180., 760.]);
    w.app.open(Path::new("examples/creature-controls.animproj"));
    w.wait_import();
    w.settle();
    w.click("Creature");
    w.pos("Set controller key");
    let (id, clip, times) = {
        let p = w.app.project.read().unwrap();
        let times = w.app.editor.key_times(&p, w.app.selected);
        (
            w.app.editor.creature.selected.unwrap(),
            p.clip_id.unwrap(),
            times,
        )
    };
    assert!(times.len() > 1);
    w.app
        .project
        .write()
        .unwrap()
        .set_view(Some(clip), times[0])
        .unwrap();
    w.settle();
    w.click("Next key");
    assert_eq!(w.app.project.read().unwrap().time, times[1]);
    w.key(Key::ArrowLeft, Modifiers::NONE);
    assert_eq!(w.app.project.read().unwrap().time, times[0]);
    let to = (times[0] + times[1]) / 2.;
    let rev = w.app.project.read().unwrap().revision;
    let action = Action::Appendage(
        id,
        crate::appendage::Edit::MoveKey {
            clip_id: clip,
            time_seconds: times[0],
            to_seconds: to,
        },
    );
    w.app.apply(&w.ctx, rev, action);
    w.settle();
    assert_eq!(w.app.project.read().unwrap().time, to);
    w.click("Delete key");
    let p = w.app.project.read().unwrap();
    assert_eq!(w.app.editor.key_times(&p, w.app.selected), times[1..]);
}
#[test]
fn open_export_cannot_ignore_a_new_ik_preview() {
    let mut w = Window::new(sample(), [1400., 800.]);
    w.app.selected = w
        .app
        .project
        .read()
        .unwrap()
        .rig()
        .unwrap()
        .nodes
        .iter()
        .position(|node| node.name == "Hand.L");
    w.settle();
    w.click("Limb IK");
    w.click("Add IK for selected joint");
    w.click("Export…");
    let start = w
        .labels
        .iter()
        .find(|(s, _)| s.starts_with("X "))
        .unwrap()
        .1;
    w.drag(start, start + Vec2::new(12., 0.));
    w.pos("Apply or reset the pose preview before exporting.");
    w.click("Set key");
    let p = w.app.project.read().unwrap();
    assert_eq!(w.app.editor.key_times(&p, w.app.selected), [0.]);
}

#[test]
fn mcp_disconnect_asks_before_closing_dirty_window() {
    let mut w = Window::new(sample(), [680., 480.]);
    w.click("Set pose key");
    w.app.mcp = Some(Arc::new(AtomicBool::new(false)));
    w.settle();
    w.pos("Save changes?");
    w.click("Cancel");
    assert!(!w.app.blocked());
    assert!(w.app.project.read().unwrap().dirty);
}

impl Window {
    fn joint_position(&mut self, name: &str) -> Pos2 {
        let out = self.raw(egui::RawInput::default());
        let rect = out
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Mesh(m)
                    if m.vertices.len() == 4
                        && m.vertices[0].color == Color32::from_rgb(23, 32, 46) =>
                {
                    Some(Rect::from_two_pos(m.vertices[0].pos, m.vertices[2].pos))
                }
                _ => None,
            })
            .expect("3D view");
        let p = self.app.project.read().unwrap();
        let node = p
            .rig()
            .unwrap()
            .nodes
            .iter()
            .position(|j| j.name == name)
            .unwrap();
        let pose = p.pose(p.clip_id, p.time).unwrap();
        self.app
            .camera
            .projection(rect)
            .point(pose.world[node].w_axis.truncate())
    }
}

#[test]
fn bone_tip_rotates_parent_and_keys_only_rotation_once() {
    for size in [[680., 480.], [1180., 760.]] {
        let mut w = Window::new(sample(), size);
        let start = w.joint_position("Hand.L");
        let pivot = w.joint_position("Forearm.L");
        let end = pivot + (start - pivot).rot90();
        let original_rev = w.app.project.read().unwrap().revision;
        w.drag(start, end);
        let tip = w.joint_position("Hand.L");
        assert!(tip.distance(end) < 0.5, "{tip:?} should be {end:?}");
        {
            let p = w.app.project.read().unwrap();
            assert_eq!(p.revision, original_rev + 1);
            let node = w.app.selected.unwrap();
            assert_eq!(p.rig().unwrap().nodes[node].name, "Forearm.L");
            let tracks = &p.content.clips[0].tracks;
            assert_eq!(
                tracks
                    .iter()
                    .filter(|t| t.node == node && t.times.contains(&0.))
                    .count(),
                1
            );
        }
        w.key(Key::Z, Modifiers::COMMAND);
        assert!(w.joint_position("Hand.L").distance(start) < 0.1);
        w.key(Key::G, Modifiers::NONE);
        w.drag(start, start + Vec2::new(19., -17.));
        assert!(
            w.joint_position("Hand.L")
                .distance(start + Vec2::new(19., -17.))
                < 0.2
        );
        w.key(Key::Z, Modifiers::COMMAND);
        assert!(!w.app.project.read().unwrap().dirty);
        w.key(Key::I, Modifiers::NONE);
        assert!(w.app.project.read().unwrap().dirty);
    }
}

#[test]
fn cancel_drag_and_pan_leave_animation_intact() {
    let mut w = Window::new(sample(), [1180., 760.]);
    let start = w.joint_position("Hand.L");
    let button = |pos, pressed, button| Event::PointerButton {
        pos,
        pressed,
        button,
        modifiers: Modifiers::NONE,
    };
    w.frame(vec![
        Event::PointerMoved(start),
        button(start, true, egui::PointerButton::Primary),
    ]);
    let end = start - Vec2::new(12., 44.);
    w.frame(vec![Event::PointerMoved(end)]);
    assert!(w.app.project.read().unwrap().has_window_preview());
    w.key(Key::Escape, Modifiers::NONE);
    w.frame(vec![button(end, false, egui::PointerButton::Primary)]);
    w.settle();
    assert!(w.joint_position("Hand.L").distance(start) < 0.1);
    assert!(!w.app.project.read().unwrap().has_window_preview());
    w.frame(vec![
        Event::PointerMoved(start),
        button(start, true, egui::PointerButton::Middle),
    ]);
    w.frame(vec![Event::PointerMoved(end)]);
    w.frame(vec![button(end, false, egui::PointerButton::Middle)]);
    w.settle();
    assert!(w.joint_position("Hand.L").distance(end) < 0.2);
    assert!(!w.app.project.read().unwrap().dirty);
}

#[test]
fn linked_hand_can_be_dragged_from_keys_without_creating_an_fk_key() {
    let mut w = Window::new(sample(), [1180., 760.]);
    let start = w.joint_position("Hand.L");
    w.drag(start, start);
    w.click("+ IK target");
    w.pos("IK target linked");
    w.click("Keys");
    let start = w.joint_position("Hand.L");
    let end = start - Vec2::new(41., 35.);
    w.drag(start, end);
    let p = w.app.project.read().unwrap();
    let chain = &p.content.chains[0];
    assert_eq!(chain.keys[&0].len(), 1);
    assert!(!w.app.editor.in_keys());
    assert_eq!(p.revision, 3);
    assert!(
        p.content.clips[0]
            .tracks
            .iter()
            .all(|t| !t.times.contains(&0.))
    );
}

fn four_limbs() -> Viewer {
    use crate::ik::ChainSetup;
    let mut p = Project::default();
    let path = Path::new("examples/figure-rig.glb");
    p.load(Rig::import(path).unwrap(), None, path);
    p.create_clip(p.revision, "Sword study".into(), 1.).unwrap();
    for name in ["Hand.L", "Hand.R", "Foot.L", "Foot.R"] {
        let tip_id = p
            .rig()
            .unwrap()
            .nodes
            .iter()
            .position(|j| j.name == name)
            .unwrap();
        let id = p
            .create_ik(
                p.revision,
                ChainSetup {
                    name: Some(name.into()),
                    tip_id,
                    axis: None,
                    min_bend_degrees: 8.,
                    max_bend_degrees: if name.starts_with("Hand") { 120. } else { 110. },
                },
            )
            .unwrap();
        p.edit_ik(
            p.revision,
            id,
            crate::core::IkEdit::RootLimits(Some([[-165., 165.], [-85., 85.], [-165., 165.]])),
        )
        .unwrap();
    }
    Viewer::new(Arc::new(SharedProject::new(p)), false)
}

#[test]
fn sword_five_poses_four_limbs_and_smooth_preview() {
    use crate::core::IkEdit;
    use glam::{EulerRot, Quat};
    let mut w = Window::new(four_limbs(), [1400., 860.]);
    let shared = w.app.project.clone();
    let id = shared.read().unwrap().clip_id.unwrap();
    let hand = shared.read().unwrap().content.chains[0].tip_id;
    w.app.selected = Some(hand);
    w.settle();
    w.click("Props…");
    w.click("+ Sword");
    w.app.figure.props.open = false;
    {
        let mut p = shared.write().unwrap();
        assert_eq!(p.content.props.len(), 1);
        let pose = p.pose(Some(id), 0.).unwrap();
        let rot = pose.world[hand].to_scale_rotation_translation().1;
        let (a, b, c) = (rot.inverse() * Quat::from_rotation_z(-0.52)).to_euler(EulerRot::XYZ);
        p.content.props[0].degrees = [a, b, c].map(f32::to_degrees);
        p.content.props[0].offset = [0., 0.055, 0.];
    }
    w.click("Экшн-фигурка");
    let chains = shared.read().unwrap().content.chains.clone();
    let times = [0., 7., 15., 23., 30.].map(|f| f / 30.);
    for (n, t) in times.into_iter().enumerate() {
        shared.write().unwrap().set_view(Some(id), t).unwrap();
        w.settle();
        for (side, c) in chains.iter().enumerate() {
            let mut g = c.goal;
            let height = [0., 0.16, 0.41, 0.22, 0.][n];
            g.target += match side {
                0 => Vec3::new(-0.11 - height * 0.42, height, 0.14 + 0.3 * height),
                1 => Vec3::new(0.08 + height * 0.22, height * 0.3, 0.13),
                2 => Vec3::new(0., height * 0.25 + 0.04, height * 0.25),
                _ => Vec3::new(0., 0.025 + height * 0.05, 0.03),
            };
            let rev = shared.read().unwrap().revision;
            w.app.apply(
                &w.ctx,
                rev,
                Action::Ik(
                    c.id,
                    IkEdit::SetGoal {
                        at: Some((id, t)),
                        goal: g,
                    },
                ),
            );
        }
        w.settle();
        assert!(w.app.figure.active(), "{:?}", w.app.error);
        w.click("Store pose");
        assert!(!w.app.figure.active(), "{:?}", w.app.error);
        assert_eq!(
            shared.read().unwrap().content.chains[0].keys[&id].len(),
            n + 1
        );
    }
    let poses = times.map(|t| shared.read().unwrap().pose(Some(id), t).unwrap().world);
    let rev = shared.read().unwrap().revision;
    w.click("Preview range");
    assert!(w.app.figure.smoothing(), "{:?}", w.app.error);
    assert_eq!(shared.read().unwrap().revision, rev);
    let middle = 2. / 30.;
    let before = shared.read().unwrap().pose(Some(id), middle).unwrap().world[hand];
    let preview = w
        .app
        .figure
        .stage
        .as_ref()
        .unwrap()
        .draft
        .pose(Some(id), middle)
        .unwrap()
        .world[hand];
    assert!(!before.abs_diff_eq(preview, 1e-4));
    w.click("Apply");
    let mut lock = shared.write().unwrap();
    let p = &mut *lock;
    assert_eq!(p.duration(), 1.);
    assert_eq!(p.revision, rev + 1);
    assert!(p.pose(Some(id), middle).unwrap().world[hand].abs_diff_eq(preview, 1e-5));
    for (k, &t) in times.iter().enumerate() {
        let pose = p.pose(Some(id), t).unwrap();
        assert!(
            pose.world
                .iter()
                .zip(&poses[k])
                .all(|(a, b)| a.abs_diff_eq(*b, 1e-5))
        );
    }
    let offset = p.content.props[0].matrix(p.rig().unwrap(), &p.pose(Some(id), 0.).unwrap());
    let relative = poses[0][hand].inverse() * offset;
    let mut max_error = 0_f32;
    let mut smallest = 180_f32;
    let mut largest = 0_f32;
    for frame in 0..=30 {
        let pose = p.pose(Some(id), frame as f32 / 30.).unwrap();
        let world = p.content.props[0].matrix(p.rig().unwrap(), &pose);
        let local = pose.world[hand].inverse() * world;
        max_error = max_error.max((local.w_axis - relative.w_axis).length());
        assert!(local.abs_diff_eq(relative, 1e-5));
        assert_eq!(pose.ik.len(), 4);
        for c in &chains {
            let result = pose.ik.iter().find(|r| r.chain_id == c.id).unwrap();
            let angle = result.bend_degrees.unwrap();
            smallest = smallest.min(angle);
            largest = largest.max(angle);
            assert!(angle >= c.min_bend_degrees - 0.001 && angle <= c.max_bend_degrees + 0.001);
            let [a, b, d] = c.joints().map(|node| pose.world[node].w_axis.truncate());
            let measured = (b - a).angle_between(d - b).to_degrees();
            assert!((angle - measured).abs() < 0.01, "{angle} vs {measured}");
            let root = Quat::from_array(p.rig().unwrap().nodes[c.root_id].rest.rotation).inverse()
                * Quat::from_array(pose.local[c.root_id].rotation);
            let (x, y, z) = root.to_euler(EulerRot::XYZ);
            for (value, [min, max]) in [x, y, z].into_iter().zip(c.root_limits.unwrap()) {
                assert!(value.to_degrees() >= min - 0.01 && value.to_degrees() <= max + 0.01);
            }
        }
    }
    println!(
        "5 key poses, 31 samples, 124 joints checked. Max grip error {max_error:.9} m. Bend range {smallest:.3}..{largest:.3} degrees"
    );
    p.history(p.revision, false).unwrap();
    assert!(before.abs_diff_eq(p.pose(Some(id), middle).unwrap().world[hand], 1e-5));
    p.history(p.revision, true).unwrap();
    p.set_view(Some(id), 0.5).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("sword.animproj");
    p.save(&file).unwrap();
    let (rig, saved) = project_file::open(&file).unwrap();
    let mut restored = Project::default();
    restored.load(rig, saved, &file);
    assert_eq!(restored.content.props.len(), 1);
    assert!(restored.pose(Some(id), middle).unwrap().world[hand].abs_diff_eq(preview, 1e-5));
    if let Some(export) = std::env::var_os("ANIMATIONAPP_FIGURE_EXAMPLE") {
        std::fs::copy(&file, export).unwrap();
    }
}

#[test]
fn live_take_replaces_only_range_and_can_be_undone() {
    use super::capture::{Frame, Take};
    use crate::core::{PoseEdit, Preview};
    let app = sample();
    let mut lock = app.project.write().unwrap();
    let p = &mut *lock;
    let node = p
        .rig()
        .unwrap()
        .nodes
        .iter()
        .position(|j| j.name == "Root")
        .unwrap();
    let clip = p.clip_id.unwrap();
    let original = [0., 0.1, 0.2, 0.8, 0.9, 1.].map(|t| p.pose(Some(clip), t).unwrap().world);
    let rev = p.revision;
    let mut take = Take::arm(p, 0.3, 0.7, 30.).unwrap();
    for (clock, x) in [(7., 0.), (7.2, 0.3), (7.4, 0.6)] {
        let delta = PoseEdit {
            node_id: node,
            translation: Some([x, 0.15, 0.]),
            rotation: None,
            scale: None,
        };
        let pose = Frame::read(
            p,
            Preview {
                local: Some(delta),
                ..Default::default()
            },
        )
        .unwrap();
        take.sample(clock, pose);
    }
    take.finish(p).unwrap();
    assert_eq!(p.revision, rev + 1);
    let value = p.pose(Some(clip), 0.5).unwrap().authored[node].translation[0];
    assert!((value - 0.3).abs() < 1e-5, "Recorded {value}");
    assert_eq!(
        p.content.clips[clip]
            .tracks
            .iter()
            .find(|t| t.node == node)
            .unwrap()
            .times
            .iter()
            .filter(|t| (0.3..=0.7).contains(*t))
            .count(),
        13
    );
    for (i, time) in [0., 0.1, 0.2, 0.8, 0.9, 1.].into_iter().enumerate() {
        let now = p.pose(Some(clip), time).unwrap();
        assert!(
            now.world
                .iter()
                .zip(&original[i])
                .all(|(a, b)| a.abs_diff_eq(*b, 1e-5)),
            "Outside range at {time}"
        );
    }
    p.history(p.revision, false).unwrap();
    assert!(!p.dirty);
}

#[test]
fn transition_mask_preserves_hard_cuts_and_original_keys() {
    use crate::motion::{Curve, Span};
    let app = sample();
    let mut p = app.project.write().unwrap();
    let id = p.clip_id.unwrap();
    let full = Span {
        clip: id,
        from: 0.,
        to: p.duration(),
        curve: Curve::Ease,
    };
    let times: Vec<_> = p.content.clips[id]
        .tracks
        .iter()
        .flat_map(|t| t.times.clone())
        .collect();
    p.content.transition(full).unwrap();
    assert!(
        times
            .iter()
            .all(|&t| p.content.sample_time(Some(id), t) == t)
    );
    p.content
        .transition(Span {
            from: 0.25,
            to: 0.75,
            curve: Curve::Original,
            ..full
        })
        .unwrap();
    assert_eq!(p.content.sample_time(Some(id), 0.371), 0.371);
    assert_ne!(p.content.sample_time(Some(id), 0.01), 0.01);
    p.content
        .transition(Span {
            from: 0.,
            to: 0.03,
            curve: Curve::Hold,
            ..full
        })
        .unwrap();
    assert_eq!(p.content.sample_time(Some(id), 0.02), 0.);
}

#[test]
fn manual_multi_joint_and_live_gestures() {
    let mut w = Window::new(sample(), [1400., 850.]);
    w.click("Экшн-фигурка");
    w.click("+ 30 frames");
    let shared = w.app.project.clone();
    let original = shared.read().unwrap().revision;
    let a = w.joint_position("Hand.L");
    w.drag(a, a + Vec2::new(-18., -38.));
    let b = w.joint_position("Hand.R");
    w.drag(b, b + Vec2::new(15., -22.));
    assert!(w.app.figure.active());
    assert_eq!(original, shared.read().unwrap().revision);
    w.key(Key::I, Modifiers::NONE);
    assert!(!w.app.figure.active(), "{:?}", w.app.error);
    assert_eq!(original + 1, shared.read().unwrap().revision);
    assert!(w.joint_position("Hand.L").distance(a) > 8.);
    assert!(w.joint_position("Hand.R").distance(b) > 8.);
    w.click("Copy");
    w.click("Mirror");
    assert!(w.app.figure.active());
    w.click("Discard");
    w.click("Record range");
    assert!(w.app.figure.recording());
    let hand = w.joint_position("Hand.L");
    w.drag(hand, hand + Vec2::new(-12., 42.));
    for _ in 0..68 {
        w.frame(vec![]);
    }
    assert!(!w.app.figure.active(), "{:?}", w.app.error);
    let p = shared.read().unwrap();
    assert!(p.playing);
    assert_eq!(original + 2, p.revision);
    assert_eq!(w.app.figure.times(&p).len(), 31);
}

#[test]
fn prop_follows_deformed_triangle_and_survives_reload() {
    use crate::props::Mount;
    let mut w = Window::new(sample(), [1400., 850.]);
    w.click("Props…");
    w.click("+ Sword");
    w.click("Pick surface");
    let hand = w.joint_position("Hand.L");
    w.drag(hand, hand);
    let mut guard = w.app.project.write().unwrap();
    let p = &mut *guard;
    let item = &p.content.props[0];
    let Mount::Surface {
        surface,
        triangle,
        weights,
    } = item.mount
    else {
        panic!("No triangle picked at {hand:?}: {:?}", w.app.error)
    };
    let rig = p.rig().unwrap();
    let mesh = &rig.surfaces[surface];
    let check = |time| {
        let pose = p.pose(p.clip_id, time).unwrap();
        let points = rig.display_positions(mesh, &pose);
        let [a, b, c] = mesh.triangles[triangle].map(|i| points[i]);
        let matrix = item.matrix(rig, &pose);
        assert!(
            matrix
                .w_axis
                .truncate()
                .distance(a * weights.x + b * weights.y + c * weights.z)
                < 1e-5
        );
        assert!((matrix.x_axis.truncate().dot((b - a).normalize()) - 1.).abs() < 1e-5);
        matrix.w_axis
    };
    assert!(check(0.).distance(check(0.5)) > 0.01);
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("item.animproj");
    p.save(&file).unwrap();
    let (_, saved) = project_file::open(&file).unwrap();
    assert!(matches!(
        saved.unwrap().content.props[0].mount,
        Mount::Surface { .. }
    ));
}

#[test]
fn local_axis_limits_block_unreachable_hand_and_foot_targets() {
    use crate::core::IkEdit;
    use glam::Quat;
    let viewer = four_limbs();
    let mut p = viewer.project.write().unwrap();
    for c in p.content.chains.clone() {
        let rev = p.revision;
        p.edit_ik(rev, c.id, IkEdit::RootLimits(Some([[0., 0.]; 3])))
            .unwrap();
        let mut goal = c.goal;
        goal.target += Vec3::new(1.5, 0.6, 2.);
        let rev = p.revision;
        p.edit_ik(rev, c.id, IkEdit::SetGoal { at: None, goal })
            .unwrap();
        let pose = p.pose(p.clip_id, 0.).unwrap();
        let result = pose.ik.iter().find(|i| i.chain_id == c.id).unwrap();
        assert_eq!(result.detail.as_deref(), Some("local_axis_limit"));
        assert!(result.residual_meters > 0.1);
        assert!((result.bend_degrees.unwrap() - c.min_bend_degrees).abs() < 0.01);
        let rest = Quat::from_array(p.rig().unwrap().nodes[c.root_id].rest.rotation);
        let actual = Quat::from_array(pose.local[c.root_id].rotation);
        assert!(actual.dot(rest).abs() > 0.99999);
    }
}

#[test]
fn unskinned_glb_prop_includes_node_transform() {
    // A rigid triangle with no skeleton and a translated attachment origin.
    let mut json = br#"{"asset":{"version":"2.0"},"buffers":[{"byteLength":36}],"bufferViews":[{"buffer":0,"byteLength":36}],"accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]}],"meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}],"nodes":[{"mesh":0,"translation":[0,2,0]}],"scenes":[{"nodes":[0]}],"scene":0}"#.to_vec();
    while !json.len().is_multiple_of(4) {
        json.push(b' ');
    }
    let mut bytes = b"glTF".to_vec();
    for n in [2, 28 + json.len() as u32 + 36, json.len() as u32] {
        bytes.extend(n.to_le_bytes());
    }
    bytes.extend(b"JSON");
    bytes.extend(json);
    bytes.extend(36u32.to_le_bytes());
    bytes.extend(b"BIN\0");
    for n in [0f32, 0., 0., 1., 0., 0., 0., 1., 0.] {
        bytes.extend(n.to_le_bytes());
    }
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("shield.glb");
    std::fs::write(&path, bytes).unwrap();
    let prop = crate::props::Prop::load(&path, 0).unwrap();
    prop.validate(four_limbs().project.read().unwrap().rig().unwrap())
        .unwrap();
    assert_eq!(prop.parts[0].triangles.len(), 1);
    assert_eq!(prop.parts[0].vertices[1], Vec3::new(1., 2., 0.));
}

#[test]
fn figure_drag_between_limbs_without_switching_tools() {
    let mut w = Window::new(four_limbs(), [1400., 860.]);
    w.click("Экшн-фигурка");
    let chains = w.app.project.read().unwrap().content.chains.clone();
    for (name, chain) in ["Hand.L", "Hand.R", "Foot.L", "Foot.R"]
        .into_iter()
        .zip(&chains)
    {
        let pos = w.joint_position(name);
        w.drag(pos, pos + Vec2::new(8., -26.));
        assert_eq!(w.app.selected, Some(chain.tip_id), "{name}");
        assert!(w.app.figure.active(), "{name} {:?}", w.app.error);
    }
    w.key(Key::I, Modifiers::NONE);
    let p = w.app.project.read().unwrap();
    for (c, original) in p.content.chains.iter().zip(&chains) {
        let target = c.sample(p.clip_id, 0.).target;
        assert!(target.distance(original.goal.target) > 0.02, "{}", c.name);
    }
}

fn new_avatar(kind: &str) -> Window {
    let mut w = Window::new(
        Viewer::new(Arc::new(SharedProject::default()), false),
        [1470., 920.],
    );
    w.click("Создать новую");
    w.click(kind);
    assert!(w.app.figure.enabled, "{:?}", w.app.error);
    w
}
#[test]
fn r6_first_shot() {
    let mut w = new_avatar("Roblox R6");
    let joint = w.joint_position("Right Arm");
    w.drag(joint + Vec2::new(0., 52.), joint + Vec2::new(42., 38.));
    assert!(w.app.figure.active());
    w.click("Снять кадр");
    let p = w.app.project.read().unwrap();
    assert!(p.content.chains.is_empty());
    assert_eq!(p.rig().unwrap().nodes.iter().filter(|n| n.joint).count(), 7);
    assert_eq!(w.app.figure.times(&p), vec![0.]);
    assert!((p.time - 1. / 30.).abs() < 1e-5);
    let arm = p
        .rig()
        .unwrap()
        .nodes
        .iter()
        .position(|n| n.name == "Right Arm")
        .unwrap();
    assert!(p.pose(p.clip_id, 0.).unwrap().local[arm].rotation[3].abs() < 0.999);
}
#[test]
fn recorded_jitter_is_reduced_without_moving_ends() {
    use super::capture::{Frame, Take};
    let viewer = four_limbs();
    let mut p = viewer.project.write().unwrap();
    let mut t = Take::arm(&p, 0., 1., 30.).unwrap();
    let chain = p.content.chains[0].clone();
    for i in 0..=30 {
        let mut g = chain.goal;
        g.target.x += if i == 0 || i == 30 {
            0.
        } else if i % 2 == 0 {
            0.025
        } else {
            -0.025
        };
        let frame = Frame::read(
            &p,
            crate::core::Preview {
                goal: Some((chain.id, g)),
                ..Default::default()
            },
        )
        .unwrap();
        t.sample(i as f64 / 30., frame);
    }
    t.finish_filtered(&mut p, 3).unwrap();
    let c = &p.content.chains[0];
    let keys = &c.keys[&0];
    assert_eq!(keys.len(), 31);
    for k in [keys.first().unwrap(), keys.last().unwrap()] {
        assert_eq!(k.goal.target, chain.goal.target);
    }
    assert!(
        keys.iter()
            .all(|k| (k.goal.target.x - chain.goal.target.x).abs() < 0.01)
    );
    assert!((keys[15].goal.target.x - chain.goal.target.x).abs() < 1e-5);
}

#[test]
fn r15_stop_motion_sword() {
    use crate::core::IkEdit;
    use crate::export::{self, Profile, Request};
    let mut w = new_avatar("Roblox R15");
    let shared = w.app.project.clone();
    let chain = shared.read().unwrap().content.chains[0].clone();
    let old = shared.read().unwrap().pose(Some(0), 0.).unwrap().world;
    w.click("LeftLowerArm");
    w.click("Оси · LeftLowerArm");
    w.click("Y+45°");
    {
        let p = shared.read().unwrap();
        let c = &p.content.chains[0];
        assert!(
            c.axis.abs_diff_eq(
                glam::Quat::from_rotation_y(std::f32::consts::FRAC_PI_4) * Vec3::X,
                1e-4
            ),
            "{:?} {:?}",
            c.axis,
            w.app.error
        );
        let now = p.pose(Some(0), 0.).unwrap();
        for (i, m) in old.iter().enumerate() {
            assert!(m.abs_diff_eq(now.world[i], 0.001), "joint {i}");
        }
        assert_eq!(p.rule(c.mid_id).hinge, Some(0));
    }
    w.click("LeftHand");
    w.click("Props…");
    w.click("+ Sword");
    w.app.figure.props.open = false;
    {
        let mut p = shared.write().unwrap();
        let sword = &mut p.content.props[0];
        sword.offset = [0., -0.065, 0.];
        sword.degrees = [-90., 0., 0.];
        sword.scale = 0.78;
    }
    let hand = w.joint_position("LeftHand");
    w.drag(hand, hand + Vec2::new(-15., 40.));
    assert!(w.app.figure.active(), "{:?}", w.app.error);
    w.click("Снять кадр");
    let mut angles = Vec::new();
    for shift in [
        [0., 0.19, -0.20],
        [0., 0.33, -0.22],
        [-1.2, 0.38, 0.],
        [0., 0.595, 0.],
        [0., 0.24, -0.21],
    ] {
        let p = shared.read().unwrap();
        let at = p.time;
        let rev = p.revision;
        let mut goal = p.content.chains[0].goal;
        goal.target += Vec3::from(shift);
        drop(p);
        w.app.apply(
            &w.ctx,
            rev,
            Action::Ik(
                chain.id,
                IkEdit::SetGoal {
                    at: Some((0, at)),
                    goal,
                },
            ),
        );
        w.settle();
        w.click("Снять кадр");
        let p = shared.read().unwrap();
        let pose = p.pose(Some(0), at).unwrap();
        let result = pose.ik.iter().find(|v| v.chain_id == chain.id).unwrap();
        let angle = result.bend_degrees.unwrap();
        angles.push(angle);
        assert!((0.0..=135.001).contains(&angle));
        let q = glam::Quat::from_array(pose.local[chain.mid_id].rotation);
        assert!(q.xyz().cross(p.content.chains[0].axis).length() < 1e-4);
        if shift[0] < -1. {
            assert!(result.residual_meters > 0.4);
        }
    }
    assert!(
        angles[0] > 10. && angles[2] < 1. && angles[3] > 134.9,
        "{angles:?}"
    );
    let at = 2. / 30.;
    let prev = shared.read().unwrap().pose(Some(0), at).unwrap().world[chain.tip_id];
    shared.write().unwrap().set_view(Some(0), at).unwrap();
    w.settle();
    let pos = w.joint_position("LeftHand");
    w.drag(pos, pos + Vec2::new(-14., 6.));
    w.click("Снять кадр");
    {
        let p = shared.read().unwrap();
        assert_eq!(w.app.figure.times(&p).len(), 6);
        assert!((p.time - 3. / 30.).abs() < 1e-5);
        assert!(!prev.abs_diff_eq(p.pose(Some(0), at).unwrap().world[chain.tip_id], 1e-4));
    }
    w.click("▶ Кадры");
    assert!(shared.read().unwrap().playing);
    for _ in 0..9 {
        w.frame(vec![]);
    }
    w.key(Key::Space, Modifiers::NONE);
    let mut p = shared.write().unwrap();
    assert!(!p.playing);
    p.time = 1. / 30.;
    // Align the blade with a readable silhouette in the opening camera view.
    let wrist = p.pose(Some(0), p.time).unwrap().world[chain.tip_id]
        .to_scale_rotation_translation()
        .1;
    let rot = wrist.inverse() * glam::Quat::from_rotation_z(1.05);
    let (x, y, z) = rot.to_euler(glam::EulerRot::XYZ);
    p.content.props[0].degrees = [x, y, z].map(f32::to_degrees);
    let tmp = tempfile::tempdir().unwrap();
    let out = std::env::var_os("ANIMATIONAPP_STOP_DEMO")
        .map(PathBuf::from)
        .unwrap_or(tmp.path().to_path_buf());
    p.save(&out.join("R15-Sword.animproj")).unwrap();
    let snapshot = p.export_snapshot().unwrap();
    let side = p.pose(Some(0), 3. / 30.).unwrap();
    assert!(
        side.ik
            .iter()
            .find(|r| r.chain_id == chain.id)
            .unwrap()
            .residual_meters
            > 0.4,
        "out-of-range pose lost on playback"
    );
    let mut truth = vec![];
    for i in 0..=30 {
        let pose = p.pose(Some(0), i as f32 / 30.).unwrap();
        let grip = p.content.props[0].matrix(p.rig().unwrap(), &pose);
        truth.push(serde_json::json!({"hand":pose.world[chain.tip_id].w_axis.truncate(),"sword":grip.w_axis.truncate(),"tip":grip.transform_point3(Vec3::Y)}));
    }
    std::fs::write(out.join("truth.json"), serde_json::to_vec(&truth).unwrap()).unwrap();
    println!("R15 angles {angles:?}");
    for profile in [
        Profile::Blender,
        Profile::RobloxStudio,
        Profile::UnrealEngine,
    ] {
        if profile.needs_blender() && std::env::var_os("ANIMATIONAPP_STOP_DEMO").is_none() {
            continue;
        }
        let request = Request {
            profile,
            clip_ids: vec![0],
            frames_per_second: 30,
            output_directory: out.clone(),
            bundle_name: Some(profile.slug().into()),
            blender_path: std::env::var_os("ANIMATIONAPP_TEST_BLENDER").map(PathBuf::from),
        };
        let report = export::run(&snapshot, &request).unwrap();
        if profile == Profile::Blender {
            let mut baked = Project::default();
            baked.replace(Rig::import(&report.plan.bundle.join("animation.glb")).unwrap());
            let item = baked
                .rig()
                .unwrap()
                .nodes
                .iter()
                .position(|n| n.name.starts_with("Prop_0_"))
                .unwrap();
            for i in 0..=30 {
                let time = i as f32 / 30.;
                let pose = p.pose(Some(0), time).unwrap();
                let grip = p.content.props[0].matrix(p.rig().unwrap(), &pose);
                let actual = baked.pose(Some(0), time).unwrap();
                assert!(actual.world[item].abs_diff_eq(grip, 1e-4), "grip at {i}");
                let surface = baked.rig().unwrap().surfaces.last().unwrap();
                let point = baked.rig().unwrap().display_positions(surface, &actual)[0];
                let vertex = p.content.props[0].parts.last().unwrap().vertices[0];
                assert!(
                    point.abs_diff_eq(grip.transform_point3(vertex), 1e-4),
                    "vertex at {i}"
                );
            }
        }
    }
}

#[test]
fn bent_reorientation_manual_clamp_and_sword_recording() {
    use crate::core::IkEdit;
    let mut w = new_avatar("Roblox R15");
    let shared = w.app.project.clone();
    let chain = shared.read().unwrap().content.chains[0].clone();
    w.click("LeftHand");
    w.click("Props…");
    w.click("+ Sword");
    w.app.figure.props.open = false;
    {
        let mut p = shared.write().unwrap();
        let mut goal = chain.goal;
        goal.target += Vec3::new(0., 0.15, -0.12);
        let rev = p.revision;
        p.edit_ik(rev, chain.id, IkEdit::SetGoal { at: None, goal })
            .unwrap();
        let original = p.pose(Some(0), 0.).unwrap();
        let mut rule = p.rule(chain.mid_id);
        rule.frame *= glam::Quat::from_rotation_y(45_f32.to_radians());
        p.set_rule(chain.mid_id, rule).unwrap();
        let after = p.pose(Some(0), 0.).unwrap();
        for (m, v) in original.world.iter().zip(&after.world) {
            assert!(m.abs_diff_eq(*v, 1e-5));
        }
        let head = p
            .rig()
            .unwrap()
            .nodes
            .iter()
            .position(|n| n.name == "Head")
            .unwrap();
        let mut rule = p.rule(head);
        rule.enabled = true;
        rule.hinge = Some(0);
        rule.bounds[0] = [0., 35.];
        p.set_rule(head, rule).unwrap();
        let edit = crate::core::PoseEdit {
            node_id: head,
            translation: None,
            scale: None,
            rotation: Some(glam::Quat::from_rotation_x(2.).to_array()),
        };
        let pose = p
            .preview_pose(
                Some(0),
                0.,
                crate::core::Preview {
                    local: Some(edit),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(
            glam::Quat::from_array(pose.local[head].rotation)
                .abs_diff_eq(glam::Quat::from_rotation_x(35f32.to_radians()), 1e-5)
        );
    }
    w.settle();
    w.click("Фильтр выкл.");
    w.click("Средний");
    w.click("Record range");
    let start = w.joint_position("LeftHand");
    w.drag(start, start + Vec2::new(-38., -15.));
    for _ in 0..72 {
        w.frame(vec![]);
    }
    assert!(!w.app.figure.active(), "{:?}", w.app.error);
    w.key(Key::Space, Modifiers::NONE);
    let rev = shared.read().unwrap().revision;
    w.click("Убрать дрожание");
    assert!(w.app.figure.smoothing(), "{:?}", w.app.error);
    w.click("Discard");
    let p = shared.read().unwrap();
    assert_eq!(rev, p.revision);
    assert_eq!(p.content.chains[0].keys[&0].len(), 31);
    for i in 0..=30 {
        let pose = p.pose(Some(0), i as f32 / 30.).unwrap();
        let grip = p.content.props[0].matrix(p.rig().unwrap(), &pose);
        assert!(grip.abs_diff_eq(pose.world[chain.tip_id], 1e-5));
        assert!(pose.ik.iter().all(|r| r.bend_degrees.unwrap() <= 135.01));
    }
}

#[test]
fn custom_glb_can_shoot_from_new_dialog() {
    let mut w = Window::new(
        Viewer::new(Arc::new(SharedProject::default()), false),
        [1100., 730.],
    );
    w.app
        .request(Intent::Open(PathBuf::from("examples/figure-rig.glb"), true));
    w.wait_import();
    w.settle();
    assert!(w.app.figure.enabled);
    w.key(Key::K, Modifiers::NONE);
    let p = w.app.project.read().unwrap();
    assert_eq!(w.app.figure.times(&p), vec![0.]);
    assert!((p.time - 1. / 30.).abs() < 1e-6);
}

fn crossing_arm(percent: f32) -> Viewer {
    use crate::{collision::Setting, core::IkEdit};
    let mut project = Project::default();
    super::workflow::create_avatar(&mut project, true).unwrap();
    let chain = project.content.chains[0].clone();
    let target = project
        .rig()
        .unwrap()
        .nodes
        .iter()
        .position(|n| n.name == "UpperTorso")
        .unwrap();
    Arc::make_mut(&mut project.content.clips[0]).duration = 1. / 30.;
    for (i, z) in [-0.43, 0.43].into_iter().enumerate() {
        let mut goal = chain.goal;
        goal.target = Vec3::new(-0.19, 1.16, z);
        goal.pole = Vec3::new(-1.1, 0.6, 0.);
        project
            .edit_ik(
                project.revision,
                chain.id,
                IkEdit::SetGoal {
                    at: Some((0, i as f32 / 30.)),
                    goal,
                },
            )
            .unwrap();
    }
    project
        .configure_collisions(
            project.revision,
            vec![Setting {
                part: chain.tip_id,
                targets: vec![target],
                percent,
                enabled: true,
            }],
        )
        .unwrap();
    Viewer::new(Arc::new(SharedProject::new(project)), false)
}

#[test]
fn contact_smooth_subframe_markers_and_click() {
    for percent in [0., 20., 100.] {
        let mut w = Window::new(crossing_arm(percent), [1340., 850.]);
        let shared = w.app.project.clone();
        let before = {
            let p = shared.read().unwrap();
            for t in [0., 1. / 30.] {
                let pose = p.pose(Some(0), t).unwrap();
                assert!(p.contacts_at(&pose).is_empty());
            }
            serde_json::to_vec(&p.content.chains).unwrap()
        };
        w.click("Preview range");
        assert!(w.app.figure.smoothing());
        let markers = w
            .app
            .figure
            .stage
            .as_ref()
            .unwrap()
            .draft
            .export_snapshot()
            .unwrap()
            .scan(0, 0., 1. / 30., 30)
            .unwrap();
        assert!(!markers.is_empty());
        assert!(markers.iter().all(|e| e.start > 0. && e.end < 1. / 30.));
        assert_eq!(markers.iter().any(|e| e.hit.exceeded), percent < 100.);
        assert_eq!(markers.iter().any(|e| !e.hit.exceeded), percent > 0.);
        let sample = markers
            .iter()
            .find(|e| e.hit.exceeded)
            .unwrap_or(&markers[0]);
        println!(
            "{}%: {} intervals. peak {:.5}s, {:.2}%, {:.4} studs; over={}",
            percent,
            markers.len(),
            sample.time_seconds,
            sample.hit.percent,
            sample.hit.depth_studs,
            sample.hit.exceeded
        );
        let out = w.raw(egui::RawInput::default());
        assert!(shared.read().unwrap().playing);
        // Simulate a slow display that skips the entire 1/30 s transition.
        w.app.review.crossed(0., 0., (0., 1. / 30.), 1. / 30.);
        w.raw(egui::RawInput::default());
        assert!(
            w.labels
                .iter()
                .any(|(s, _)| s.contains("Пик · кадр 0.500") && s.contains("LeftHand"))
        );
        let marker = out
            .shapes
            .iter()
            .find_map(|s| {
                if let egui::Shape::Circle(c) = &s.shape
                    && c.fill == super::review::tint(percent < 100.)
                    && c.radius == 4.
                    && c.center.y > 700.
                {
                    Some(c.center)
                } else {
                    None
                }
            })
            .expect("marker on the collision strip");
        w.drag(marker, marker);
        let p = shared.read().unwrap();
        let focus = p
            .collision_focus
            .expect("clicked marker must select contact");
        assert_eq!(focus.hit.exceeded, percent < 100.);
        assert!(!p.playing && (p.time - focus.time_seconds).abs() < 1e-6);
        assert!(p.content.transitions.is_empty());
        assert!(
            w.labels
                .iter()
                .any(|(s, _)| s.contains("LeftHand / UpperTorso") && s.contains("studs"))
        );
        drop(p);
        w.click("Apply");
        let mut p = shared.write().unwrap();
        assert_eq!(before, serde_json::to_vec(&p.content.chains).unwrap());
        assert!(p.content.transitions.len() == 1);
        let after = p
            .export_snapshot()
            .unwrap()
            .scan(0, 0., 1. / 30., 30)
            .unwrap();
        assert_eq!(
            serde_json::to_vec(&after).unwrap(),
            serde_json::to_vec(&markers).unwrap()
        );
        if percent == 20.
            && let Some(out) = std::env::var_os("ANIMATIONAPP_CONTACT_EXAMPLE")
        {
            p.time = 1. / 60.;
            p.save(Path::new(&out)).unwrap();
            let (rig, saved) = crate::project_file::open(Path::new(&out)).unwrap();
            let mut reopened = Project::default();
            reopened.load(rig, saved, Path::new(&out));
            assert_eq!(p.content.collisions, reopened.content.collisions);
        }
    }
}

#[test]
fn contact_ik_path_stops_before_exit() {
    use crate::collision::{Hitbox, Kind};
    for (percent, shape) in [0., 20., 100.]
        .into_iter()
        .flat_map(|n| [Kind::Auto, Kind::Box, Kind::Ellipsoid].map(|s| (n, s)))
    {
        let viewer = crossing_arm(percent);
        let mut p = viewer.project.write().unwrap();
        let c = p.content.chains[0].clone();
        if shape != Kind::Auto {
            let rev = p.revision;
            p.edit_contacts(
                rev,
                vec![],
                vec![Hitbox {
                    shape,
                    thickness_studs: Some(0.65),
                    length_studs: Some(0.75),
                    ..Hitbox::auto(c.tip_id)
                }],
            )
            .unwrap();
        }
        let desired = c.keys[&0][1].goal;
        let rev = p.revision;
        p.edit_ik(
            rev,
            c.id,
            crate::core::IkEdit::SetGoal {
                at: Some((0, 0.)),
                goal: desired,
            },
        )
        .unwrap();
        let final_pose = p.pose(Some(0), 0.).unwrap();
        let z = final_pose.world[c.tip_id].w_axis.z;
        println!("IK {shape:?} limit {percent}, final wrist z={z}");
        if percent < 100. {
            assert!(z < 0. && z > -0.43);
        } else {
            assert!((z - 0.43).abs() < 1e-4);
        }
        let hits = p.contacts_at(&final_pose);
        assert!(
            hits.iter()
                .all(|h| !h.exceeded || h.percent < percent + 0.001)
        );
    }
}

#[test]
fn contact_group_translation_and_manual_preview() {
    use crate::collision::{Group, STUD, Setting};
    use crate::core::{PoseEdit, Preview};
    let mut p = Project::default();
    super::workflow::create_avatar(&mut p, false).unwrap();
    let node = |name: &str| {
        p.rig()
            .unwrap()
            .nodes
            .iter()
            .position(|n| n.name == name)
            .unwrap()
    };
    let arm = node("Left Arm");
    let leg = node("Left Leg");
    let body = node("Torso");
    p.configure_collisions(
        p.revision,
        vec![
            Setting {
                part: arm,
                targets: vec![body],
                percent: 20.,
                enabled: true,
            },
            Setting {
                part: leg,
                targets: vec![body],
                percent: 0.,
                enabled: true,
            },
        ],
    )
    .unwrap();
    let start = p.pose(Some(0), 0.).unwrap();
    let old = Vec3::from(start.authored[arm].translation);
    let edit = PoseEdit {
        node_id: arm,
        translation: Some((old + Vec3::X * 2.5).to_array()),
        rotation: None,
        scale: None,
    };
    let preview = p
        .preview_pose(
            Some(0),
            0.,
            Preview {
                local: Some(edit),
                ..Default::default()
            },
        )
        .unwrap();
    let expected = 0.01 + 0.30 * 0.2;
    assert!((preview.world[arm].w_axis.x - start.world[arm].w_axis.x - expected).abs() < 1e-4);
    let rev = p.revision;
    let fraction = p
        .transform_group(
            rev,
            Group {
                parts: vec![arm, leg],
                shift_studs: Vec3::X * 2.5 / STUD,
                degrees: Vec3::ZERO,
                pivot_studs: None,
            },
        )
        .unwrap();
    assert!((fraction * 2.5 - expected).abs() < 1e-4);
    let now = p.pose(Some(0), 0.).unwrap();
    for n in [arm, leg] {
        assert!((now.world[n].w_axis.x - start.world[n].w_axis.x - expected).abs() < 1e-4);
    }
}

#[test]
fn contact_rotation_sweeps_clear_endpoints_and_large_move_stops_at_two_studs() {
    use crate::collision::{Group, STUD, Setting, Shape};
    use crate::core::PoseEdit;
    let mut p = Project::default();
    super::workflow::create_avatar(&mut p, false).unwrap();
    let arm = p
        .rig()
        .unwrap()
        .nodes
        .iter()
        .position(|n| n.name == "Left Arm")
        .unwrap();
    let body = p
        .rig()
        .unwrap()
        .nodes
        .iter()
        .position(|n| n.name == "Torso")
        .unwrap();
    let rule = |percent| {
        vec![Setting {
            part: arm,
            targets: vec![body],
            percent,
            enabled: true,
        }]
    };
    p.configure_collisions(p.revision, rule(0.)).unwrap();
    let movement = Group {
        parts: vec![arm],
        shift_studs: Vec3::ZERO,
        degrees: Vec3::Y * 180.,
        pivot_studs: Some(Vec3::new(-0.48, 1.075, -0.48) / STUD),
    };
    let fraction = p.transform_group(p.revision, movement.clone()).unwrap();
    assert!(fraction > 0. && fraction < 0.05, "{fraction}");
    p.history(p.revision, false).unwrap();
    p.configure_collisions(p.revision, rule(100.)).unwrap();
    assert_eq!(p.transform_group(p.revision, movement).unwrap(), 1.);
    assert!(p.contacts_at(&p.pose(Some(0), 0.).unwrap()).is_empty());
    p.history(p.revision, false).unwrap();
    p.configure_collisions(p.revision, rule(20.)).unwrap();
    // A ten stud arm starts with a three stud gap, sweeps thirty studs.
    let shapes = &mut Arc::get_mut(p.rig.as_mut().unwrap()).unwrap().colliders;
    shapes[arm] = Shape {
        center: Vec3::new(0.48 - 9. * STUD, -0.25, 0.),
        half: Vec3::new(5. * STUD, 0.1, 0.1),
        fallback: false,
    };
    shapes[body] = Shape {
        center: Vec3::new(0., 0.32, 0.),
        half: Vec3::splat(STUD),
        fallback: false,
    };
    let base = p.pose(Some(0), 0.).unwrap();
    let start = Vec3::from(base.local[arm].translation);
    let edit = |d: f32| PoseEdit {
        node_id: arm,
        translation: Some((start + Vec3::X * d * STUD).to_array()),
        rotation: None,
        scale: None,
    };
    let mut exact = [edit(5.)];
    assert_eq!(p.guarded_edits(Some(0), 0., &mut exact).unwrap(), 1.);
    p.set_pose(p.revision, vec![edit(30.)]).unwrap();
    let pose = p.pose(Some(0), 0.).unwrap();
    let accepted = (pose.world[arm].w_axis.x - base.world[arm].w_axis.x) / STUD;
    assert!((accepted - 5.).abs() < 0.0001, "accepted {accepted}");
    let hit = p.contacts_at(&pose)[0];
    assert!((hit.depth_studs - 2.).abs() < 0.0001);
    assert!((hit.limit_studs - 2.).abs() < 0.0001);
    assert!(!hit.exceeded);
    p.set_pose(p.revision, vec![edit(30.)]).unwrap();
    let retry = p.pose(Some(0), 0.).unwrap();
    assert!((retry.world[arm].w_axis.x - pose.world[arm].w_axis.x).abs() < 1e-5);
    p.set_pose(p.revision, vec![edit(0.)]).unwrap();
    let back = p.pose(Some(0), 0.).unwrap();
    assert!((back.world[arm].w_axis.x - base.world[arm].w_axis.x).abs() < 1e-5);
}

#[test]
fn contact_group_config_panel() {
    let mut w = Window::new(crossing_arm(20.), [1450., 1000.]);
    w.app.hierarchy = false;
    w.click("Коллизии");
    w.click("Снять выбор");
    w.click("LeftHand");
    w.click("Отключить");
    let p = w.app.project.read().unwrap();
    assert!(!p.content.collisions.values().next().unwrap().enabled);
    drop(p);
    w.click("Включить / обновить");
    assert!(w.app.project.read().unwrap().content.collisions_on());
}

#[test]
fn contact_claw_preview_matches_saved_key() {
    use crate::appendage::{Edit, Hinge, Preset, Values};
    use crate::collision::Setting;
    use crate::core::Preview;
    let mut p = Project::default();
    super::workflow::create_avatar(&mut p, false).unwrap();
    let node = |s: &str| {
        p.rig()
            .unwrap()
            .nodes
            .iter()
            .position(|n| n.name == s)
            .unwrap()
    };
    let (a, b, body) = (node("Left Arm"), node("Right Arm"), node("Torso"));
    let hinge = Hinge {
        axis: Vec3::Z,
        closed_degrees: 0.,
        open_degrees: 90.,
    };
    let id = p
        .create_appendage(
            p.revision,
            "Pincer".into(),
            Preset::Claw {
                left_id: a,
                right_id: b,
                left: hinge,
                right: Hinge {
                    axis: -Vec3::Z,
                    ..hinge
                },
            },
        )
        .unwrap();
    p.edit_appendage(
        p.revision,
        id,
        Edit::Set {
            values: Values::Claw { opening: 0. },
        },
    )
    .unwrap();
    p.configure_collisions(
        p.revision,
        vec![Setting {
            part: a,
            targets: vec![body],
            enabled: true,
            percent: 0.,
        }],
    )
    .unwrap();
    let values = Values::Claw { opening: 1. };
    let preview = Preview {
        appendage: Some((id, values)),
        ..Preview::default()
    };
    let (safe, t) = p.safe_preview(Some(0), 0., preview).unwrap();
    assert!(t > 0. && t < 1., "{t}");
    p.edit_appendage(
        p.revision,
        id,
        Edit::UpsertKey {
            clip_id: 0,
            time_seconds: 0.,
            values,
        },
    )
    .unwrap();
    assert_eq!(
        p.content.appendages[0].sample(Some(0), 0.),
        safe.appendage.unwrap().1
    );
}

#[test]
fn hitbox_window_custom_bone_preview_apply_and_reset() {
    use crate::collision::Kind;
    let mut w = Window::new(sample(), [1450., 1000.]);
    let shared = w.app.project.clone();
    w.click("Forearm.L");
    w.click("Коллизии");
    w.click("Хитбоксы костей");
    w.click("Эллипсоид");
    let b = w.app.editor.contacts.preview().unwrap();
    assert_eq!(
        shared.read().unwrap().rig().unwrap().nodes[b.part].name,
        "Forearm.L"
    );
    assert!(shared.read().unwrap().content.hitboxes.is_empty());
    w.click("Применить форму");
    assert_eq!(
        shared.read().unwrap().content.hitbox(b.part).shape,
        Kind::Ellipsoid
    );
    w.click("Коробка");
    w.click("Применить форму");
    assert_eq!(
        shared.read().unwrap().content.hitbox(b.part).shape,
        Kind::Box
    );
    w.click("Авто");
    w.click("Применить форму");
    assert!(shared.read().unwrap().content.hitboxes.is_empty());
    w.click("Настроить пары для кости");
    assert!(!w.app.editor.contacts.bones);
}

#[test]
fn review_window_tools_and_analysis() {
    let mut w = Window::new(sample(), [1450., 1000.]);
    w.click("Проверка");
    w.settle();
    for title in [
        "Раскадровка",
        "Видео AVI",
        "Контрольная точка",
        "Сравнить A/B",
    ] {
        w.pos(title);
    }
    w.click("Диагностика");
    for _ in 0..150 {
        w.settle();
        if !w.app.inspection.running() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(3));
    }
    w.pos("Готово  /  Диагностика");
}

#[test]
fn review_window_sword_all_outputs() {
    let path = Path::new("examples/Sword-strike.animproj");
    let (rig, state) = project_file::open(path).unwrap();
    let shared = Arc::new(SharedProject::default());
    shared.write().unwrap().load(rig, state, path);
    let mut w = Window::new(Viewer::new(shared.clone(), false), [1500., 1050.]);
    let tmp = tempfile::tempdir().unwrap();
    w.app.inspection.folder = Some(tmp.path().to_path_buf());
    w.click("Проверка");
    w.settle();
    for title in [
        "Контрольная точка",
        "Раскадровка",
        "Сравнить A/B",
        "Диагностика",
        "Видео AVI",
    ] {
        w.click(title);
        let limit = std::time::Instant::now() + std::time::Duration::from_secs(45);
        while w.app.inspection.running() {
            assert!(std::time::Instant::now() < limit);
            std::thread::sleep(std::time::Duration::from_millis(25));
            w.frame(vec![]);
        }
        w.settle();
        w.pos(&format!("Готово  /  {title}"));
        if title == "Раскадровка" {
            w.click("1.50 с");
            assert_eq!(shared.read().unwrap().time, 1.5);
        }
    }
    assert_eq!(tmp.path().read_dir().unwrap().count(), 4);
    assert!(!shared.read().unwrap().dirty);
}

#[test]
fn body_window_enable_pin_shift_and_mass() {
    let path = Path::new("examples/Sword-strike.animproj");
    let (rig, saved) = project_file::open(path).unwrap();
    let shared = Arc::new(SharedProject::default());
    shared.write().unwrap().load(rig, saved, path);
    let mut w = Window::new(Viewer::new(shared.clone(), false), [1500., 1050.]);
    w.click("Баланс");
    w.settle();
    w.click("Включить Full Body IK");
    w.settle();
    assert!(shared.read().unwrap().content.bodies[&0].enabled);
    w.click("Контакты");
    w.settle();
    w.click("Закрепить контакт");
    w.settle();
    assert!(shared.read().unwrap().content.bodies[&0].contacts[0].support);
    w.click("Перенос веса");
    w.settle();
    w.click("Мировые координаты XZ");
    w.settle();
    w.click("Записать перенос веса");
    assert_eq!(shared.read().unwrap().content.bodies[&0].shifts.len(), 1);
    w.click("Массы");
    w.settle();
    w.click("Применить массу");
    assert_eq!(shared.read().unwrap().content.masses.len(), 1);
}

#[test]
fn graph_window_ik_arc_and_bezier_drag() {
    let path = Path::new("examples/Sword-balance.animproj");
    let (rig, saved) = project_file::open(path).unwrap();
    let shared = Arc::new(SharedProject::default());
    shared.write().unwrap().load(rig, saved, path);
    let mut w = Window::new(Viewer::new(shared.clone(), false), [1640., 1120.]);
    w.app.selected = Some(6);
    w.click("Графики");
    w.settle();
    w.click("+ Слой");
    w.settle();
    w.click("Создать дугу");
    w.settle();
    let key = || shared.read().unwrap().stack().unwrap().layers[0].curves[1].keys[0];
    let before = key().handles.unwrap();
    let out = w.raw(Default::default());
    let mut handles = out
        .shapes
        .iter()
        .filter_map(|item| match &item.shape {
            egui::Shape::Circle(c) if c.radius == 4.5 && c.stroke.color == GOLD => Some(c.center),
            _ => None,
        })
        .collect::<Vec<_>>();
    handles.sort_by(|a, b| a.x.total_cmp(&b.x));
    let origin = handles[0];
    let rev = shared.read().unwrap().revision;
    w.drag(origin, origin + Vec2::new(26., 22.));
    assert_eq!(shared.read().unwrap().revision, rev + 1);
    assert_ne!(key().handles.unwrap(), before);
    w.click("Ускорение · м/с²");
    w.click("Кривая");
    w.click("Виден");
    assert!(shared.read().unwrap().stack().unwrap().layers[0].muted);
}

#[test]
fn dynamics_window_motion_and_combat() {
    let path = Path::new("examples/Sword-graph.animproj");
    let (rig, saved) = project_file::open(path).unwrap();
    let shared = Arc::new(SharedProject::default());
    shared.write().unwrap().load(rig, saved, path);
    shared.write().unwrap().set_view(Some(0), 0.72).unwrap();
    let mut w = Window::new(Viewer::new(shared.clone(), false), [1640., 1120.]);
    w.app.selected = Some(6);
    let rev = shared.read().unwrap().revision;
    w.click("Динамика");
    w.settle();
    w.click("Рассчитать отклик");
    for _ in 0..150 {
        if w.app.dynamics.motion.is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(40));
        w.frame(vec![]);
    }
    assert!(w.app.dynamics.motion.is_some());
    assert_eq!(shared.read().unwrap().revision, rev);
    w.settle();
    w.click("Добавить слоем");
    w.settle();
    assert_eq!(shared.read().unwrap().revision, rev + 1);
    w.click("Боевые тайминги");
    w.settle();
    w.click("+ У клинка");
    w.settle();
    w.click("Сохранить разметку");
    w.settle();
    assert_eq!(shared.read().unwrap().attack().unwrap().targets.len(), 1);
    w.click("Проверить взмах");
    for _ in 0..200 {
        if w.app.dynamics.report.is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(40));
        w.frame(vec![]);
    }
    let report = w.app.dynamics.report.as_ref().unwrap();
    let hit = &report.hits[0];
    assert!(hit.first_seconds < 0.72 && hit.last_seconds > 0.72);
    let t = hit.first_seconds;
    w.settle();
    let label = w
        .labels
        .iter()
        .find(|(name, _)| name.starts_with("Цель 1   "))
        .unwrap()
        .0
        .clone();
    w.click(&label);
    assert_eq!(shared.read().unwrap().time, t);
}

#[test]
fn production_window_preview_map_and_pose() {
    let path = Path::new("examples/Sword-combat.animproj");
    let (rig, saved) = project_file::open(path).unwrap();
    let shared = Arc::new(SharedProject::default());
    shared.write().unwrap().load(rig, saved, path);
    let mut w = Window::new(Viewer::new(shared.clone(), false), [1640., 1120.]);
    let rev = shared.read().unwrap().revision;
    let wait = |w: &mut Window| {
        for _ in 0..300 {
            if !w.app.production.busy() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
            w.frame(vec![]);
        }
        w.settle();
    };
    w.click("Монтаж");
    w.settle();
    w.click("+ Фрагмент");
    w.settle();
    w.click("Окно комбо");
    w.settle();
    w.click("Рассчитать предпросмотр");
    wait(&mut w);
    w.pos("Сохранить копию…");
    w.click("Смотреть");
    w.settle();
    w.click("Пауза");
    w.click("Перенос и варианты");
    w.settle();
    w.click("R6");
    w.settle();
    w.click("Сопоставить кости");
    wait(&mut w);
    w.pos("Таблица костей");
    w.click("Рассчитать предпросмотр");
    wait(&mut w);
    w.pos("Смотреть");
    assert_eq!(shared.read().unwrap().revision, rev);
    w.click("Библиотека поз");
    w.settle();
    w.click("Запомнить позу");
    w.settle();
    assert!(
        shared
            .read()
            .unwrap()
            .content
            .library
            .contains_key("Pose 1")
    );
    w.click("Зеркально");
    w.click("Вставить ключ");
    w.settle();
    assert_eq!(shared.read().unwrap().revision, rev + 2);
}

#[test]
fn finish_window_camera_and_checks() {
    let path = Path::new("examples/Sword-combo.animproj");
    let (rig, saved) = project_file::open(path).unwrap();
    let shared = Arc::new(SharedProject::default());
    shared.write().unwrap().load(rig, saved, path);
    let mut w = Window::new(Viewer::new(shared.clone(), false), [1640., 1120.]);
    let rev = shared.read().unwrap().revision;
    w.click("Финал");
    w.settle();
    w.click("Применить камеру");
    w.settle();
    assert_eq!(shared.read().unwrap().revision, rev + 1);
    w.click("Смотреть ролик");
    w.settle();
    w.click("Стоп");
    w.settle();
    w.click("Подготовка к игре");
    w.settle();
    w.click("Проверять стык петли");
    w.click("Проверить клипы");
    for _ in 0..120 {
        if !w.app.finish.busy() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
        w.frame(vec![]);
    }
    // The original montage reverses both knees twice at the join at 60 Hz.
    let report = w.app.finish.report.as_ref().unwrap();
    assert_eq!(report["passed"], false);
    let clip = &report["clips"][0];
    assert_eq!(clip["seam"]["within_limits"], true);
    assert_eq!(clip["contact_issues"], serde_json::json!([]));
    let issues = clip["issues"].as_array().unwrap();
    assert_eq!(issues.len(), 2);
    for bone in ["LeftLowerLeg", "RightLowerLeg"] {
        assert!(
            issues
                .iter()
                .any(|i| { i["bone"] == bone && i["frame"] == 68. && i["type"] == "jitter" })
        );
    }
    assert_eq!(shared.read().unwrap().revision, rev + 1);
}
