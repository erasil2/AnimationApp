use std::sync::Arc;

use eframe::egui::{self, Color32, Pos2, Rect, RichText, Sense, Stroke, Ui, Vec2, pos2};
use glam::Vec3;

use crate::{
    core::{Project, Rig},
    edit_panel::{Action, xyz},
    tracer::{MAX_SAMPLES, Sample, Series, Settings, Space, Tracer},
};

const LINEAR: Color32 = Color32::from_rgb(99, 219, 193);
const ANGULAR: Color32 = Color32::from_rgb(185, 164, 254);
const GRID: Color32 = Color32::from_rgb(60, 75, 97);
const MUTED: Color32 = Color32::from_rgb(150, 169, 190);

pub struct TracePanel {
    pub selected: Option<u64>,
    pub show_path: bool,
    draft: Option<Draft>,
}

impl Default for TracePanel {
    fn default() -> Self {
        Self {
            selected: None,
            show_path: true,
            draft: None,
        }
    }
}

struct Draft {
    id: u64,
    revision: u64,
    settings: Settings,
    from_frame: f64,
    to_frame: f64,
}

impl Draft {
    fn new(tracer: &Tracer, revision: u64) -> Self {
        let settings = tracer.settings.clone();
        let fps = f64::from(settings.frames_per_second);
        Self {
            id: tracer.id,
            revision,
            from_frame: f64::from(settings.start_seconds) * fps,
            to_frame: f64::from(settings.end_seconds) * fps,
            settings,
        }
    }
}

impl TracePanel {
    fn selected_tracer<'a>(&self, project: &'a Project) -> Option<&'a Tracer> {
        project
            .content
            .tracers
            .iter()
            .find(|item| Some(item.id) == self.selected)
            .or_else(|| {
                project
                    .content
                    .tracers
                    .iter()
                    .find(|item| project.clip_id == Some(item.settings.clip_id))
            })
            .or_else(|| project.content.tracers.first())
    }

    pub fn overlay<'a>(&self, project: &'a Project) -> Option<(&'a Settings, Arc<Series>)> {
        if !self.show_path {
            return None;
        }
        let tracer = self.selected_tracer(project)?;
        if project.clip_id != Some(tracer.settings.clip_id) {
            return None;
        }
        let series = project.trace_series(tracer.id).ok()?;
        Some((&tracer.settings, series))
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        rig: &Rig,
        selected_joint: Option<usize>,
    ) -> Option<Action> {
        let mut action = None;
        ui.horizontal(|ui| {
            let can_create = selected_joint.zip(project.clip_id);
            if ui
                .add_enabled(can_create.is_some(), egui::Button::new("Add tracer"))
                .clicked()
                && let Some((node_id, clip_id)) = can_create
            {
                let duration = project.content.clips[clip_id].duration;
                let initial_fps = 30.0;
                let max_span = (MAX_SAMPLES - 2) as f32 / initial_fps;
                let start = if project.time <= max_span {
                    0.0
                } else {
                    (project.time - max_span * 0.5).max(0.0)
                };
                action = Some(Action::CreateTracer(Settings {
                    name: format!("{} tracer", rig.nodes[node_id].name),
                    node_id,
                    clip_id,
                    local_offset: Vec3::ZERO,
                    space: Space::World,
                    start_seconds: start,
                    end_seconds: (start + max_span).min(duration),
                    frames_per_second: initial_fps,
                    samples_per_frame: 1,
                }));
            }
            ui.checkbox(&mut self.show_path, "Show path");
        });
        let Some(mut id) = self.selected_tracer(project).map(|tracer| tracer.id) else {
            ui.label("Select a bone and a clip to trace movement.");
            return action;
        };
        let name = &project
            .content
            .tracers
            .iter()
            .find(|item| item.id == id)
            .unwrap()
            .settings
            .name;
        egui::ComboBox::from_id_salt("tracer-list")
            .selected_text(name)
            .show_ui(ui, |ui| {
                for tracer in &project.content.tracers {
                    ui.selectable_value(&mut id, tracer.id, &tracer.settings.name);
                }
            });
        self.selected = Some(id);
        let tracer = project
            .content
            .tracers
            .iter()
            .find(|item| item.id == id)
            .unwrap();
        let settings = &tracer.settings;
        let joint = &rig.nodes[settings.node_id].name;
        let clip = &project.content.clips[settings.clip_id].name;
        let space = match settings.space {
            Space::World => "World space".into(),
            Space::Root { node_id } => format!("Relative to {}", rig.nodes[node_id].name),
        };
        ui.label(RichText::new(format!("{joint} · {clip}")).strong());
        ui.label(
            RichText::new(format!(
                "{space} · {rate:.1} samples/s",
                rate = settings.sample_rate_hz()
            ))
            .color(MUTED),
        );
        egui::CollapsingHeader::new("Tracer settings").show(ui, |ui| {
            let settings_action = self.settings(ui, project, rig, tracer, selected_joint);
            action = action.take().or(settings_action);
        });
        let series = match project.trace_series(id) {
            Ok(series) => series,
            Err(err) => {
                ui.colored_label(Color32::from_rgb(255, 166, 153), format!("{err:#}"));
                return action;
            }
        };
        let playhead = (project.clip_id == Some(settings.clip_id)).then_some(project.time);
        let offset = settings.local_offset;
        ui.label(
            RichText::new(format!(
                "Point offset: {:.3}, {:.3}, {:.3} m",
                offset.x, offset.y, offset.z
            ))
            .color(MUTED),
        );
        let linear = chart(ui, &series, playhead, Curve::Linear);
        ui.label(RichText::new(format!("Orientation of {joint}")).color(MUTED));
        let angular = chart(ui, &series, playhead, Curve::Angular);
        action.or_else(|| {
            linear
                .or(angular)
                .map(|time| Action::SeekClip(settings.clip_id, time))
        })
    }

    fn settings(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        rig: &Rig,
        tracer: &Tracer,
        selected_joint: Option<usize>,
    ) -> Option<Action> {
        if self
            .draft
            .as_ref()
            .is_none_or(|draft| draft.id != tracer.id || draft.revision != project.revision)
        {
            self.draft = Some(Draft::new(tracer, project.revision));
        }
        let draft = self.draft.as_mut().unwrap();
        let settings = &mut draft.settings;
        ui.add(egui::TextEdit::singleline(&mut settings.name).hint_text("Tracer name"));
        if let Some(node_id) = selected_joint.filter(|&node| node != settings.node_id)
            && ui.button("Use selected bone").clicked()
        {
            settings.node_id = node_id;
            settings.space = Space::World;
        }
        ui.label(&rig.nodes[settings.node_id].name);
        let mut offset = settings.local_offset.to_array();
        if xyz(ui, "Joint-local offset · m", &mut offset, 0.01) {
            settings.local_offset = offset.into();
        }
        let mut ancestors = Vec::new();
        let mut current = Some(settings.node_id);
        while let Some(node) = current {
            ancestors.push(node);
            current = rig.nodes[node].parent;
        }
        let default_root = ancestors
            .iter()
            .rev()
            .copied()
            .find(|&node| rig.nodes[node].joint)
            .unwrap_or(settings.node_id);
        let mut root_space = matches!(settings.space, Space::Root { .. });
        if ui
            .checkbox(&mut root_space, "Relative to ancestor")
            .changed()
        {
            settings.space = if root_space {
                Space::Root {
                    node_id: default_root,
                }
            } else {
                Space::World
            };
        }
        if let Space::Root { node_id } = &mut settings.space {
            egui::ComboBox::from_id_salt("tracer-space")
                .selected_text(&rig.nodes[*node_id].name)
                .show_ui(ui, |ui| {
                    for id in ancestors {
                        ui.selectable_value(node_id, id, &rig.nodes[id].name);
                    }
                });
        }
        let old_fps = settings.frames_per_second;
        ui.horizontal(|ui| {
            ui.add(
                egui::DragValue::new(&mut settings.frames_per_second)
                    .range(1.0..=240.0)
                    .prefix("FPS ")
                    .speed(0.1),
            );
            ui.add(
                egui::DragValue::new(&mut settings.samples_per_frame)
                    .range(1..=16)
                    .suffix(" samples/frame"),
            );
        });
        let fps = f64::from(settings.frames_per_second);
        if settings.frames_per_second != old_fps {
            draft.from_frame *= fps / f64::from(old_fps);
            draft.to_frame *= fps / f64::from(old_fps);
        }
        let duration = project.content.clips[settings.clip_id].duration;
        let clip_frames = f64::from(duration) * fps;
        ui.horizontal(|ui| {
            ui.add(
                egui::DragValue::new(&mut draft.from_frame)
                    .range(0.0..=clip_frames)
                    .prefix("From frame ")
                    .speed(0.25)
                    .max_decimals(3),
            );
            ui.add(
                egui::DragValue::new(&mut draft.to_frame)
                    .range(0.0..=clip_frames)
                    .prefix("To ")
                    .speed(0.25)
                    .max_decimals(3),
            );
        });
        let mut action = None;
        ui.horizontal(|ui| {
            if ui.button("Apply settings").clicked() {
                settings.start_seconds = ((draft.from_frame / fps) as f32).min(duration);
                settings.end_seconds = ((draft.to_frame / fps) as f32).min(duration);
                action = Some(Action::EditTracer(tracer.id, Some(settings.clone())));
            }
            if ui.button("Remove").clicked() {
                action = Some(Action::EditTracer(tracer.id, None));
            }
        });
        action
    }
}

#[derive(Clone, Copy)]
enum Curve {
    Linear,
    Angular,
}

impl Curve {
    fn title(self) -> &'static str {
        match self {
            Self::Linear => "Linear speed · m/s",
            Self::Angular => "Angular speed · °/s",
        }
    }

    fn color(self) -> Color32 {
        match self {
            Self::Linear => LINEAR,
            Self::Angular => ANGULAR,
        }
    }

    fn speed(self, sample: &Sample) -> Option<f64> {
        match self {
            Self::Linear => sample.linear_meters_per_second,
            Self::Angular => sample.angular_degrees_per_second,
        }
    }
}

fn chart(ui: &mut Ui, series: &Series, playhead: Option<f32>, curve: Curve) -> Option<f32> {
    ui.label(RichText::new(curve.title()).color(curve.color()).strong());
    let (response, painter) = ui.allocate_painter(
        Vec2::new(ui.available_width().max(80.0), 109.0),
        Sense::click_and_drag(),
    );
    let plot = Rect::from_min_max(
        response.rect.left_top() + Vec2::new(36.0, 7.0),
        response.rect.right_bottom() - Vec2::new(8.0, 17.0),
    );
    let first = series.samples.first()?;
    let last = series.samples.last()?;
    let duration = last.time_seconds - first.time_seconds;
    let max = series
        .samples
        .iter()
        .filter_map(|sample| curve.speed(sample))
        .fold(0.0_f64, f64::max);
    let x = |time: f32| {
        if duration > 0.0 {
            plot.left() + ((time - first.time_seconds) / duration).clamp(0.0, 1.0) * plot.width()
        } else {
            plot.center().x
        }
    };
    let y = |speed: f64| plot.bottom() - (speed / max.max(1e-9)) as f32 * plot.height();
    painter.rect_filled(plot, 4.0, Color32::from_rgb(13, 20, 31));
    for ratio in [0.0_f32, 0.5, 1.0] {
        let y = plot.bottom() - ratio * plot.height();
        painter.hline(plot.x_range(), y, Stroke::new(0.75_f32, GRID));
    }
    let mono = egui::FontId::monospace(10.0);
    let scale_label = if max >= 1000.0 {
        format!("{max:.1e}")
    } else {
        format!("{max:.2}")
    };
    painter.text(
        pos2(plot.left() - 4.0, plot.top()),
        egui::Align2::RIGHT_CENTER,
        scale_label,
        mono.clone(),
        MUTED,
    );
    painter.text(
        pos2(plot.left() - 4.0, plot.bottom()),
        egui::Align2::RIGHT_CENTER,
        "0",
        mono.clone(),
        MUTED,
    );
    painter.text(
        plot.left_bottom() + Vec2::new(0.0, 4.0),
        egui::Align2::LEFT_TOP,
        format!("f{:.2}", first.frame),
        mono.clone(),
        MUTED,
    );
    if duration > 0.0 {
        painter.text(
            plot.right_bottom() + Vec2::new(0.0, 4.0),
            egui::Align2::RIGHT_TOP,
            format!("f{:.2}", last.frame),
            mono,
            MUTED,
        );
    }
    let points: Vec<_> = series
        .samples
        .iter()
        .filter_map(|sample| {
            curve
                .speed(sample)
                .map(|speed| pos2(x(sample.time_seconds), y(speed)))
        })
        .collect();
    if points.len() > 1 {
        painter.add(egui::Shape::line(
            points,
            Stroke::new(1.8_f32, curve.color()),
        ));
    } else {
        painter.text(
            plot.center(),
            egui::Align2::CENTER_CENTER,
            "One sample",
            egui::FontId::proportional(11.0),
            MUTED,
        );
    }
    if let Some(current) =
        playhead.filter(|&time| (first.time_seconds..=last.time_seconds).contains(&time))
    {
        painter.vline(
            x(current),
            plot.y_range(),
            Stroke::new(1.2_f32, Color32::WHITE),
        );
    }
    let pointer = response.interact_pointer_pos().or_else(|| {
        response
            .hovered()
            .then(|| ui.input(|input| input.pointer.hover_pos()))
            .flatten()
    });
    let mut selected = None;
    if let Some(Pos2 { x: px, .. }) = pointer {
        let ratio = ((px - plot.left()) / plot.width()).clamp(0.0, 1.0);
        if let Some(sample) = series.nearest(first.time_seconds + ratio * duration) {
            if let Some(speed) = curve.speed(sample) {
                painter.circle_filled(pos2(x(sample.time_seconds), y(speed)), 3.5, curve.color());
            }
            if response.clicked() || response.dragged() {
                selected = Some(sample.time_seconds);
            }
            let speed = curve
                .speed(sample)
                .map_or_else(|| "—".into(), |value| format!("{value:.4}"));
            response.on_hover_text(format!(
                "Frame {:.3} · {:.6} s\n{}: {speed}",
                sample.frame,
                sample.time_seconds,
                curve.title()
            ));
        }
    }
    selected
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clicking_either_curve_selects_the_exact_sample_time() {
        let series = Series {
            samples: [0.0, 0.375, 1.0]
                .into_iter()
                .map(|time_seconds| Sample {
                    time_seconds,
                    frame: f64::from(time_seconds) * 30.0,
                    position: Vec3::ZERO,
                    orientation_xyzw: [0.0, 0.0, 0.0, 1.0],
                    linear_meters_per_second: Some(1.2),
                    angular_degrees_per_second: Some(90.0),
                })
                .collect(),
        };
        for curve in [Curve::Linear, Curve::Angular] {
            let ctx = egui::Context::default();
            let pointer = pos2(158.0, 68.0);
            let mut chosen = None;
            for (frame, pressed) in [None, None, Some(true), Some(false)]
                .into_iter()
                .enumerate()
            {
                let events = pressed.map_or_else(Vec::new, |pressed| {
                    vec![
                        egui::Event::PointerMoved(pointer),
                        egui::Event::PointerButton {
                            pos: pointer,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ]
                });
                let raw = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(360.0, 225.0))),
                    time: Some(frame as f64 / 60.0),
                    events,
                    ..Default::default()
                };
                let _ = ctx.run(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        chosen = chart(ui, &series, None, curve);
                    });
                });
            }
            assert_eq!(chosen, Some(0.375));
        }
    }
}
