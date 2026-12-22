use super::*;
use crate::props::{Mount, Prop};
use anyhow::{Result, ensure};

#[derive(Default)]
pub(super) struct Assets {
    pub open: bool,
    selected: usize,
    pub picking: bool,
    pending: Option<(u64, usize, Prop)>,
}
impl Assets {
    fn commit(&mut self, p: &mut Project, index: usize, prop: Option<Prop>) -> Result<()> {
        let mut state = p.content.clone();
        if let Some(item) = prop {
            item.validate(p.rig()?)?;
            if index == state.props.len() {
                state.props.push(item);
            } else {
                state.props[index] = item;
            }
        } else {
            ensure!(index < state.props.len(), "Select an item");
            state.remove_item(index);
        }
        self.selected = index.min(state.props.len().saturating_sub(1));
        self.picking = false;
        p.commit(state);
        Ok(())
    }

    pub fn attach(
        &mut self,
        p: &Project,
        rig: &Rig,
        pose: &Pose,
        view: &Projection,
        pos: Pos2,
    ) -> bool {
        let cross = |a: Vec2, b: Vec2| a.x * b.y - a.y * b.x;
        let mut best = f32::NEG_INFINITY;
        let mut hit = None;
        for (surface, s) in rig.surfaces.iter().enumerate() {
            let vertices = rig.display_positions(s, pose);
            for (triangle, ids) in s.triangles.iter().enumerate() {
                let world = ids.map(|i| vertices[i]);
                let [a, b, c] = world.map(|v| view.point(v));
                let det = cross(b - a, c - a);
                if det.abs() < 1e-6 {
                    continue;
                }
                let v = cross(pos - a, c - a) / det;
                let w = cross(b - a, pos - a) / det;
                let weights = Vec3::new(1. - v - w, v, w);
                if weights.min_element() < 0. {
                    continue;
                }
                let depth = weights.dot(Vec3::from(world.map(|v| v.dot(view.forward))));
                if depth > best {
                    best = depth;
                    hit = Some(Mount::Surface {
                        surface,
                        triangle,
                        weights,
                    });
                }
            }
        }
        if let (Some(mount), Some(mut item)) = (hit, p.content.props.get(self.selected).cloned()) {
            item.mount = mount;
            item.offset = [0.; 3];
            item.degrees = [0.; 3];
            self.pending = Some((p.revision, self.selected, item));
            self.open = true;
            self.picking = false;
            true
        } else {
            false
        }
    }

    fn panel(&mut self, ctx: &egui::Context, p: &mut Project, node: usize) -> Result<()> {
        if let Some((rev, i, item)) = self.pending.take() {
            p.check_revision(rev)?;
            self.commit(p, i, Some(item))?;
        }
        if !self.open {
            return Ok(());
        }
        let rig = p.rig()?;
        let list = &p.content.props;
        self.selected = self.selected.min(list.len().saturating_sub(1));
        let mut update = None;
        let mut path = None;
        let mut open = true;
        let controls = |ui: &mut egui::Ui| {
            ui.label(format!("Selected joint  ·  {}", rig.nodes[node].name));
            ui.horizontal_wrapped(|ui| {
                if ui.add(primary("+ Sword")).clicked() {
                    update = Some((list.len(), Some(Prop::sword(node))));
                }
                if ui
                    .button("Add GLB…")
                    .on_hover_text("Embed the static geometry in the project")
                    .clicked()
                {
                    path = rfd::FileDialog::new()
                        .add_filter("GLB mesh", &["glb"])
                        .pick_file();
                }
            });
            if list.is_empty() {
                ui.label(
                    "Select a joint and insert a prop. It will follow the joint automatically.",
                );
                return;
            }
            ui.separator();
            egui::ComboBox::from_id_salt("prop")
                .selected_text(format!(
                    "{}   {}",
                    self.selected + 1,
                    list[self.selected].name
                ))
                .show_ui(ui, |ui| {
                    for (i, item) in list.iter().enumerate() {
                        ui.selectable_value(
                            &mut self.selected,
                            i,
                            format!("{}   {}", i + 1, item.name),
                        );
                    }
                });
            let i = self.selected;
            let mut item = list[i].clone();
            let mut changed = false;
            ui.label("Attachment");
            let title = match item.mount {
                Mount::Node(n) => rig.nodes[n].name.as_str(),
                Mount::Surface { .. } => "Mesh surface",
            };
            egui::ComboBox::from_id_salt("socket")
                .selected_text(title)
                .show_ui(ui, |ui| {
                    for &n in &rig.order {
                        let label = if rig.nodes[n].joint { "Bone" } else { "Node" };
                        if ui
                            .selectable_label(
                                matches!(item.mount,Mount::Node(k) if k==n),
                                format!("{label}  ·  {}", rig.nodes[n].name),
                            )
                            .clicked()
                        {
                            item.mount = Mount::Node(n);
                            changed = true;
                        }
                    }
                });
            ui.horizontal_wrapped(|ui| {
                if ui.button("Use selected joint").clicked() {
                    item.mount = Mount::Node(node);
                    changed = true;
                }
                if ui.button("Pick surface").clicked() {
                    self.picking = true;
                }
            });
            changed |= crate::edit_panel::xyz(ui, "Offset · local metres", &mut item.offset, 0.002);
            changed |=
                crate::edit_panel::xyz(ui, "Local rotation · degrees", &mut item.degrees, 0.5);
            changed |= ui
                .add(
                    egui::DragValue::new(&mut item.scale)
                        .prefix("Scale ")
                        .range(0.0001..=1000.)
                        .speed(0.01),
                )
                .changed();
            if ui.button("Reset transform").clicked() {
                item.offset = [0.; 3];
                item.degrees = [0.; 3];
                item.scale = 1.;
                changed = true;
            }
            if changed {
                update = Some((i, Some(item)));
            }
            ui.separator();
            if ui.button("Remove prop").clicked() {
                update = Some((i, None));
            }
            ui.label(
                RichText::new(
                    "Props are embedded in the project and exported with the rig and motion.",
                )
                .color(MUTED),
            );
        };
        egui::Window::new("Props & attachments")
            .open(&mut open)
            .default_width(330.)
            .vscroll(true)
            .show(ctx, controls);
        self.open = open && !self.picking;
        if let Some(path) = path {
            update = Some((list.len(), Some(Prop::load(&path, node)?)));
        }
        if let Some((index, item)) = update {
            self.commit(p, index, item)?;
            ctx.request_repaint();
        }
        Ok(())
    }
}

impl Viewer {
    pub(super) fn props_panel(&mut self, ctx: &egui::Context) {
        if self.blocked() || self.figure.active() {
            return;
        }
        let mut p = self.project.write().unwrap();
        if self.editor.draft_action(&p, self.selected).is_some() {
            return;
        }
        if self.source != p.source {
            self.figure.props = Assets::default();
            return;
        }
        if let Some(n) = self.selected
            && let Err(e) = self.figure.props.panel(ctx, &mut p, n)
        {
            self.error = Some(format!("{e:#}"));
        }
        if self.figure.props.picking {
            self.show_mesh = true;
            egui::TopBottomPanel::top("pick-surface").show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.colored_label(GOLD, "Click the character's surface to attach the prop");
                    if ui.button("Cancel").clicked()
                        || ctx.input(|i| i.key_pressed(egui::Key::Escape))
                    {
                        self.figure.props.picking = false;
                        self.figure.props.open = true;
                    }
                });
            });
        }
    }
}
