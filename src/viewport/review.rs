use super::*;
use crate::collision::{Hit, Interval};
use std::sync::mpsc::{Receiver, TryRecvError};

const PASS: Color32 = Color32::from_rgb(56, 197, 224);
const FAIL: Color32 = Color32::from_rgb(255, 92, 106);
pub(super) fn tint(over: bool) -> Color32 {
    if over { FAIL } else { PASS }
}
type Response = Result<Vec<Interval>, String>;
#[derive(Default)]
pub(super) struct Review {
    stamp: Option<(u64, u64, usize, u32, bool)>,
    worker: Option<Receiver<Response>>,
    events: Vec<Interval>,
    error: Option<String>,
    pub(super) blocked: bool,
    recent: Option<(Interval, f32)>,
}
impl Review {
    // Use the reviewed trajectory even when no rendered pose was in contact.
    // A traversal may wrap the playback range or span several complete loops.
    pub(super) fn crossed(&mut self, from: f32, to: f32, range: (f32, f32), elapsed: f32) {
        let (a, b) = range;
        let full = elapsed >= b - a;
        let crossed = self
            .events
            .iter()
            .filter(|e| {
                let t = e.time_seconds;
                t >= a
                    && t <= b
                    && (full
                        || if to >= from {
                            t > from && t <= to
                        } else {
                            t > from || t <= to
                        })
            })
            .max_by(|l, r| {
                l.hit
                    .exceeded
                    .cmp(&r.hit.exceeded)
                    .then_with(|| l.hit.percent.total_cmp(&r.hit.percent))
            });
        self.recent = self
            .recent
            .and_then(|(e, left)| (left > elapsed).then_some((e, left - elapsed)));
        if let Some(&e) = crossed
            && (e.hit.exceeded || self.recent.is_none_or(|(old, _)| !old.hit.exceeded))
        {
            self.recent = Some((e, 0.55));
        }
    }
    pub(super) fn ready(&self) -> bool {
        self.worker.is_none() && self.error.is_none()
    }
    fn accept(&mut self, result: Response) {
        match result {
            Ok(events) => self.events = events,
            Err(error) => self.error = Some(error),
        }
    }
    pub(super) fn update(&mut self, ctx: &egui::Context, base: &Project, figure: &figure::Figure) {
        if !base.playing {
            self.recent = None;
        }
        let preview = figure.smoothing();
        let p = if preview {
            &figure.stage.as_ref().unwrap().draft
        } else {
            base
        };
        let Some(id) = p.clip_id.filter(|_| p.content.collisions_on()) else {
            *self = Self::default();
            return;
        };
        let fps = figure.fps;
        let stamp = (p.source, p.revision, id, fps, preview);
        if self.stamp != Some(stamp) {
            *self = Self {
                stamp: Some(stamp),
                ..Default::default()
            };
            let Ok(snapshot) = p.export_snapshot() else {
                return;
            };
            let duration = p.duration();
            let check = move || {
                snapshot
                    .scan(id, 0., duration, fps)
                    .map_err(|e| e.to_string())
            };
            let cost = duration
                * fps as f32
                * p.content
                    .collisions
                    .values()
                    .filter(|s| s.enabled)
                    .map(|s| s.targets.len())
                    .sum::<usize>() as f32;
            if cost <= 60. && p.rig.as_ref().is_some_and(|r| r.nodes.len() < 80) {
                self.accept(check());
            } else {
                let (tx, rx) = std::sync::mpsc::channel();
                self.worker = Some(rx);
                let ctx = ctx.clone();
                std::thread::spawn(move || {
                    let _ = tx.send(check());
                    ctx.request_repaint();
                });
            }
        }
        if let Some(rx) = self.worker.as_ref() {
            let state = match rx.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => Err("Не удалось завершить проверку".into()),
            };
            self.worker = None;
            self.accept(state);
        }
    }
    pub(super) fn strip(
        &self,
        ui: &mut egui::Ui,
        p: &Project,
        time: &mut f32,
        focus: &mut Option<Interval>,
    ) -> bool {
        if self.stamp.is_none() {
            return false;
        }
        if self.worker.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Проверка коллизий между кадрами…");
            });
            return false;
        }
        if let Some(error) = &self.error {
            ui.colored_label(FAIL, error);
            return false;
        }
        let mut clicked = false;
        let n = self.events.iter().filter(|i| i.hit.exceeded).count();
        let rig = p.rig.as_deref().unwrap();
        ui.horizontal_wrapped(|ui| {
            ui.colored_label(PASS, format!("Допустимо · {}", self.events.len() - n));
            ui.colored_label(FAIL, format!("Превышение · {n}"));
            if !self.events.is_empty() {
                if ui.small_button("К следующему").clicked() {
                    let e = focus
                        .and_then(|v| {
                            self.events.iter().position(|e| {
                                e.time_seconds == v.time_seconds
                                    && e.hit.part == v.hit.part
                                    && e.hit.target == v.hit.target
                            })
                        })
                        .map(|i| &self.events[(i + 1) % self.events.len()])
                        .or_else(|| {
                            self.events
                                .iter()
                                .filter(|e| e.time_seconds > *time + 1e-6)
                                .min_by(|a, b| a.time_seconds.total_cmp(&b.time_seconds))
                        })
                        .unwrap_or(&self.events[0]);
                    *focus = Some(*e);
                    *time = e.time_seconds;
                    clicked = true;
                }
                if let Some(e) = focus.filter(|e| (e.time_seconds - *time).abs() < 1e-6) {
                    ui.colored_label(
                        tint(e.hit.exceeded),
                        format!(
                            "Кадр {:.3} · {}",
                            e.time_seconds * self.stamp.unwrap().3 as f32,
                            describe(rig, e.hit)
                        ),
                    );
                }
            } else {
                ui.label("Пересечений нет");
            }
        });
        if p.duration() <= 0. || self.events.is_empty() {
            return clicked;
        }
        let (r, paint) = ui.allocate_painter(Vec2::new(ui.available_width(), 25.), Sense::click());
        let rect = r.rect.shrink2(Vec2::new(7., 0.));
        let x = |t: f32| rect.left() + rect.width() * t / p.duration();
        paint.rect_filled(r.rect, 3., VIEWPORT);
        let mut nearest = None;
        let mut distance = f32::INFINITY;
        for e in &self.events {
            let ink = tint(e.hit.exceeded);
            let y = rect.top() + if e.hit.exceeded { 18. } else { 6.5 };
            let mark = pos2(x(e.time_seconds), y);
            let l = x(e.start);
            let h = x(e.end);
            paint.rect_filled(
                Rect::from_min_max(pos2(l - 1., y - 3.), pos2(h + 1., y + 3.)),
                2.,
                ink.gamma_multiply(0.78),
            );
            paint.circle_filled(mark, 4., ink);
            if let Some(pos) = r.hover_pos() {
                let d = pos.distance(pos2(pos.x.clamp(l, h), y)) + 0.0001 * (pos.x - mark.x).abs();
                if d < distance && d < 13. {
                    nearest = Some(*e);
                    distance = d;
                }
            }
        }
        paint.vline(x(*time), rect.y_range(), Stroke::new(1_f32, INK));
        if let Some(e) = nearest {
            if r.clicked() {
                *focus = Some(e);
                *time = e.time_seconds;
                clicked = true;
            }
            r.on_hover_text(format!(
                "{}\n{:.5}–{:.5} с · пик {:.5} с",
                describe(rig, e.hit),
                e.start,
                e.end,
                e.time_seconds
            ));
        }
        clicked
    }
}

fn describe(rig: &Rig, h: Hit) -> String {
    format!(
        "{} / {}   {:.2}% ({:.4} studs)   /   предел {:.1}% ({:.4} studs)",
        rig.nodes[h.part].name,
        rig.nodes[h.target].name,
        h.percent,
        h.depth_studs,
        h.limit_percent,
        h.limit_studs
    )
}
fn wire(
    p: &egui::Painter,
    view: &Projection,
    h: crate::collision::Hull,
    color: Color32,
    thick: f32,
) {
    h.wire(|a, b| {
        p.line_segment([view.point(a), view.point(b)], Stroke::new(thick, color));
    });
}

impl Viewer {
    pub(super) fn contact_overlay(
        &self,
        painter: &egui::Painter,
        view: &Projection,
        p: &Project,
        rig: &Rig,
        pose: &Pose,
    ) {
        let panel = &self.editor.contacts;
        let preview = panel.preview().filter(|_| self.tools);
        let draw = |i: usize, c: Color32, w: f32| {
            let spec = preview
                .filter(|b| b.part == i)
                .unwrap_or_else(|| p.content.hitbox(i));
            wire(painter, view, spec.world(rig, pose.world[i]), c, w)
        };
        if panel.open && self.tools {
            if let Some(b) = preview {
                if panel.show_all {
                    for &i in &rig.order {
                        if rig.nodes[i].joint && i != b.part {
                            draw(i, Color32::from_rgba_unmultiplied(138, 184, 240, 145), 1.);
                        }
                    }
                }
                let color = if b == p.content.hitbox(b.part) {
                    ACCENT
                } else {
                    GOLD
                };
                draw(b.part, color, 2.);
            } else {
                for i in panel.selected() {
                    draw(i, Color32::from_rgb(148, 190, 239), 1.);
                }
                for s in p.content.collisions.values().filter(|r| r.enabled) {
                    for &b in &s.targets {
                        draw(b, GOLD, 1.);
                    }
                }
            }
        }
        if preview.is_some_and(|b| b != p.content.hitbox(b.part)) {
            return;
        }
        if !p.content.collisions_on() {
            return;
        }
        let mut hits = p.contacts_at(pose);
        let posed = p.has_pose_overrides() || self.editor.draft_action(p, self.selected).is_some();
        let focus = p
            .collision_focus
            .filter(|e| !posed && (e.time_seconds - p.time).abs() < 1e-6);
        for hit in &mut hits {
            if let Some(e) = focus.filter(|e| e.hit.part == hit.part && e.hit.target == hit.target)
            {
                *hit = e.hit;
            } else if !posed
                && let Some(e) = self.review.events.iter().find(|e| {
                    e.hit.part == hit.part
                        && e.hit.target == hit.target
                        && p.time >= e.start
                        && p.time <= e.end
                })
            {
                hit.exceeded = e.hit.exceeded;
            }
            let color = tint(hit.exceeded);
            draw(hit.part, color, 2.2);
            draw(hit.target, color, 2.2);
        }
        if let Some(hit) = focus
            .map(|e| e.hit)
            .or_else(|| hits.iter().find(|h| h.exceeded).copied())
            .or_else(|| hits.first().copied())
        {
            let a = p.content.hull(rig, hit.part, pose.world[hit.part]).center;
            let b = p
                .content
                .hull(rig, hit.target, pose.world[hit.target])
                .center;
            let pos = view.point((a + b) * 0.5);
            painter.circle(pos, 6., tint(hit.exceeded), Stroke::new(2_f32, VIEWPORT));
            rig_tools::tag(
                painter,
                painter.clip_rect().left_bottom() + Vec2::new(12., -65.),
                &format!(
                    "{} / {} · {:.1}% ({:.3} studs) · лимит {:.1}% ({:.3} studs)",
                    rig.nodes[hit.part].name,
                    rig.nodes[hit.target].name,
                    hit.percent,
                    hit.depth_studs,
                    hit.limit_percent,
                    hit.limit_studs
                ),
                tint(hit.exceeded),
            );
        }
        if let Some((event, _)) = self.review.recent
            && p.playing
            && event.hit.part < rig.nodes.len()
            && event.hit.target < rig.nodes.len()
        {
            let hit = event.hit;
            rig_tools::tag(
                painter,
                painter.clip_rect().left_top() + Vec2::new(10., 38.),
                &format!(
                    "Пик · кадр {:.3} · {} / {} · {:.1}% · лимит {:.1}%",
                    event.time_seconds * self.figure.fps as f32,
                    rig.nodes[hit.part].name,
                    rig.nodes[hit.target].name,
                    hit.percent,
                    hit.limit_percent
                ),
                tint(hit.exceeded),
            );
        }
        if self.review.blocked {
            rig_tools::tag(
                painter,
                painter.clip_rect().left_top() + Vec2::new(10., 38.),
                "Предел коллизии · движение остановлено",
                FAIL,
            );
        }
    }
}
