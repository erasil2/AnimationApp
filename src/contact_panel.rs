use crate::{
    collision::{Group, Hitbox, Kind, Setting},
    core::{Project, Rig},
    edit_panel::Action,
};
use eframe::egui::{self, Ui};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Panel {
    pub open: bool,
    pub bones: bool,
    pub show_all: bool,
    bone: Option<usize>,
    last_selection: Option<usize>,
    loaded: Option<Hitbox>,
    draft: Option<Hitbox>,
    parts: BTreeSet<usize>,
    rules: BTreeMap<usize, Setting>,
    base: Option<BTreeMap<usize, Setting>>,
    owner: Option<usize>,
    shift: [f32; 3],
    rotation: [f32; 3],
    filter: String,
}
impl Panel {
    pub fn show(
        &mut self,
        ui: &mut Ui,
        p: &Project,
        rig: &Rig,
        selected: Option<usize>,
    ) -> Option<Action> {
        let mut action = None;
        if self.base.as_ref() != Some(&p.content.collisions) {
            self.rules = p.content.collisions.clone();
            self.base = Some(self.rules.clone());
            if self.parts.is_empty() {
                self.parts
                    .extend(self.rules.values().filter(|r| r.enabled).map(|r| r.part));
                if self.parts.is_empty()
                    && let Some(n) = selected
                {
                    self.parts.insert(n);
                }
            }
        }
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.bones, false, "Пары");
            ui.selectable_value(&mut self.bones, true, "Хитбоксы костей");
        });
        if self.bones {
            return self.bone_editor(ui, p, rig, selected);
        }
        ui.small("Выберите движущиеся части. Процент задаёт, насколько глубоко каждая из них может войти в цель.");
        ui.horizontal(|ui| {
            if ui.button("Все").clicked() {
                self.parts
                    .extend(rig.order.iter().copied().filter(|&n| rig.nodes[n].joint));
            }
            if ui.button("Снять выбор").clicked() {
                self.parts.clear();
            }
            if let Some(n) = selected
                && ui.button("+ Из сцены").clicked()
            {
                self.parts.insert(n);
            }
        });
        ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("Поиск части тела"));
        let filter = self.filter.to_lowercase();
        let mut ids: Vec<_> = rig
            .order
            .iter()
            .copied()
            .filter(|&n| rig.nodes[n].joint)
            .collect();
        ids.sort_by_key(|n| !p.content.collisions.get(n).is_some_and(|s| s.enabled));
        egui::ScrollArea::vertical()
            .id_salt("moving-parts")
            .max_height(98.)
            .show(ui, |ui| {
                for &n in &ids {
                    let name = &rig.nodes[n].name;
                    if !name.to_lowercase().contains(&filter) {
                        continue;
                    }
                    let mut on = self.parts.contains(&n);
                    ui.horizontal(|ui| {
                        if ui.checkbox(&mut on, name).changed() {
                            if on {
                                self.parts.insert(n);
                            } else {
                                self.parts.remove(&n);
                            }
                        }
                        let r = self.rules.entry(n).or_insert_with(|| Setting {
                            part: n,
                            targets: vec![],
                            percent: 0.,
                            enabled: false,
                        });
                        if on {
                            ui.add(
                                egui::DragValue::new(&mut r.percent)
                                    .range(0.0..=100.)
                                    .speed(0.5)
                                    .suffix("%"),
                            );
                        }
                        if r.enabled {
                            ui.colored_label(crate::viewport::ACCENT, "вкл.");
                        }
                    });
                }
            });
        if self.parts.is_empty() {
            ui.label("Отметьте хотя бы одну часть.");
            return None;
        }
        for &n in &self.parts {
            self.rules.entry(n).or_insert_with(|| Setting {
                part: n,
                targets: vec![],
                percent: 0.,
                enabled: false,
            });
        }
        if self.owner.is_some_and(|i| !self.parts.contains(&i)) {
            self.owner = None;
        }
        ui.separator();
        ui.label("Проверять столкновения для");
        egui::ComboBox::from_id_salt("owner")
            .selected_text(self.owner.map_or("Всех выбранных", |i| &rig.nodes[i].name))
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.owner, None, "Всех выбранных");
                for &n in &self.parts {
                    ui.selectable_value(&mut self.owner, Some(n), &rig.nodes[n].name);
                }
            });
        let owners: Vec<_> = self
            .parts
            .iter()
            .copied()
            .filter(|i| self.owner.is_none_or(|n| n == *i))
            .collect();
        ui.small("Цели · черта означает частичный выбор");
        ids.sort_by_key(|n| !owners.iter().any(|i| self.rules[i].targets.contains(n)));
        egui::ScrollArea::vertical()
            .max_height(82.)
            .id_salt("contact-targets")
            .show(ui, |ui| {
                for &target in &ids {
                    let sources: Vec<_> = owners.iter().copied().filter(|&n| n != target).collect();
                    if sources.is_empty() {
                        continue;
                    }
                    let count = sources
                        .iter()
                        .filter(|i| self.rules[i].targets.contains(&target))
                        .count();
                    let mut all = count == sources.len();
                    if ui
                        .add(
                            egui::Checkbox::new(&mut all, &rig.nodes[target].name)
                                .indeterminate(count != sources.len() && count != 0),
                        )
                        .changed()
                    {
                        for n in sources {
                            let list = &mut self.rules.get_mut(&n).unwrap().targets;
                            list.retain(|&i| i != target);
                            if all {
                                list.push(target);
                            }
                        }
                    }
                }
            });
        let can = self.parts.iter().all(|i| !self.rules[i].targets.is_empty());
        let mut apply = None;
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(can, crate::viewport::primary("Включить / обновить"))
                .clicked()
            {
                apply = Some(true);
            }
            if ui.button("Отключить").clicked() {
                apply = Some(false);
            }
        });
        if !can {
            ui.small("Укажите цель для каждой выбранной части.");
        }
        if let Some(enabled) = apply {
            action = Some(Action::Collisions(
                self.parts
                    .iter()
                    .map(|n| {
                        let mut r = self.rules[n].clone();
                        r.enabled = enabled;
                        r
                    })
                    .collect(),
            ));
        }
        ui.small("0% — касание · 100% — только индикация");
        ui.separator();
        egui::CollapsingHeader::new("Переместить группу").show(ui, |ui| {
            ui.small("Мировые оси. Вращение вокруг центра выбранных суставов.");
            crate::edit_panel::xyz(ui, "Смещение · studs", &mut self.shift, 0.01);
            crate::edit_panel::xyz(ui, "Поворот · °", &mut self.rotation, 0.5);
            if ui
                .add_enabled(
                    p.clip_id.is_some() && !p.playing,
                    egui::Button::new("Применить движение"),
                )
                .clicked()
            {
                action = Some(Action::Group(Group {
                    parts: self.parts.iter().copied().collect(),
                    shift_studs: self.shift.into(),
                    degrees: self.rotation.into(),
                    pivot_studs: None,
                }));
            }
        });
        if ui.button("К позированию").clicked() {
            self.open = false;
        }
        action
    }
    pub fn preview(&self) -> Option<Hitbox> {
        self.draft.filter(|_| self.open && self.bones)
    }

    fn bone_editor(
        &mut self,
        ui: &mut Ui,
        p: &Project,
        rig: &Rig,
        selected: Option<usize>,
    ) -> Option<Action> {
        let valid = |id: &usize| rig.nodes.get(*id).is_some_and(|n| n.joint);
        let selected = selected.filter(valid);
        if self.last_selection != selected {
            self.last_selection = selected;
            if let Some(n) = selected {
                self.bone = Some(n);
            }
        }
        let mut node = self
            .bone
            .filter(valid)
            .or(selected)
            .or_else(|| self.parts.iter().find(|n| valid(n)).copied())
            .or_else(|| rig.order.iter().copied().find(valid))?;
        ui.small("Выберите кость в сцене или в списке. Толщина задаётся по полному диаметру.");
        egui::ComboBox::from_id_salt("hitbox_joint")
            .width(ui.available_width() - 10.)
            .selected_text(&rig.nodes[node].name)
            .show_ui(ui, |ui| {
                for &i in &rig.order {
                    if rig.nodes[i].joint {
                        let mark = if p.content.hitboxes.contains_key(&i) {
                            " *"
                        } else {
                            ""
                        };
                        ui.selectable_value(&mut node, i, format!("{}{}", rig.nodes[i].name, mark));
                    }
                }
            });
        self.bone = Some(node);
        let original = p.content.hitbox(node);
        if self.loaded != Some(original) {
            self.draft = Some(original);
            self.loaded = Some(original);
        }
        let mut b = self.draft.unwrap_or(original);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.;
            ui.spacing_mut().button_padding.x = 6.;
            ui.selectable_value(&mut b.shape, Kind::Auto, "Авто")
                .on_hover_text("Вернуть автоматическую форму по вершинам модели");
            ui.selectable_value(&mut b.shape, Kind::Box, "Коробка")
                .on_hover_text("Прямоугольный параллелепипед вдоль кости");
            ui.selectable_value(&mut b.shape, Kind::Ellipsoid, "Эллипсоид")
                .on_hover_text("Овальный хитбокс со скруглёнными концами");
        });
        if b.shape == Kind::Auto {
            b = Hitbox::auto(node);
            ui.small(
                "Автоматический объём по геометрии модели. Для ручной настройки выберите форму.",
            );
        } else {
            let ends = &rig.bone_tips[node];
            if ends.len() > 1 {
                ui.label("Направить к суставу");
                let tail = b.tip(rig).unwrap().0;
                egui::ComboBox::from_id_salt("hitbox_child")
                    .selected_text(&rig.nodes[tail].name)
                    .show_ui(ui, |ui| {
                        for &(id, _) in ends {
                            ui.selectable_value(&mut b.child, Some(id), &rig.nodes[id].name);
                        }
                    });
            } else if let Some(&(end, _)) = ends.first() {
                ui.small(format!("До сустава {}", rig.nodes[end].name));
            } else {
                ui.small(
                    "Конечная кость. Центр взят по модели, направление — от родительского сустава.",
                );
            }
            let (width, length) = b.default_sizes(rig);
            let thickness = b.thickness_studs.get_or_insert(width);
            let speed = (*thickness * 0.01).max(0.001);
            ui.label("Толщина · studs");
            ui.horizontal(|ui| {
                let upper = (width * 4.).clamp(0.25, 100000.);
                let mut slider = (*thickness).min(upper);
                ui.spacing_mut().slider_width = (ui.available_width() - 90.).max(85.);
                if ui
                    .add(egui::Slider::new(&mut slider, 0.001..=upper).show_value(false))
                    .changed()
                {
                    *thickness = slider;
                }
                ui.add(
                    egui::DragValue::new(thickness)
                        .speed(speed)
                        .range(0.001..=100000.)
                        .max_decimals(4),
                )
                .on_hover_text("Введите точную толщину или потяните за число");
            });
            let mut different = b.depth_studs.is_some();
            ui.checkbox(&mut different, "Отдельная глубина");
            if different {
                let depth = b.depth_studs.get_or_insert(*thickness);
                ui.add(
                    egui::DragValue::new(depth)
                        .prefix("Глубина ")
                        .speed(speed)
                        .range(0.001..=100000.)
                        .suffix(" studs"),
                );
            } else {
                b.depth_studs = None;
            }
            let mut manual = b.length_studs.is_some();
            ui.checkbox(&mut manual, "Задать длину");
            if manual {
                let len = b.length_studs.get_or_insert(length.clamp(0.001, 100000.));
                ui.add(
                    egui::DragValue::new(len)
                        .prefix("Длина ")
                        .speed(speed)
                        .range(0.001..=100000.)
                        .suffix(" studs"),
                );
            } else {
                b.length_studs = None;
                ui.small(format!(
                    "Длина по кости · {:.3} studs",
                    Hitbox {
                        length_studs: None,
                        ..b
                    }
                    .default_sizes(rig)
                    .1
                ));
            }
            let mut offset = b.offset_studs.to_array();
            if crate::edit_panel::xyz(ui, "Смещение · локальные studs", &mut offset, speed)
            {
                b.offset_studs = offset.into();
            }
        }
        let mut action = None;
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(b != original, crate::viewport::primary("Применить форму"))
                .clicked()
            {
                action = Some(Action::Hitbox(b));
            }
            if ui
                .add_enabled(b != original, egui::Button::new("Отмена"))
                .clicked()
            {
                b = original;
            }
        });
        self.draft = Some(b);
        if b != original {
            ui.colored_label(crate::viewport::GOLD, "Предпросмотр · форма не применена");
        } else if p.content.collisions.get(&node).is_some_and(|r| r.enabled) {
            ui.small("Проверка для этой кости включена.");
        } else {
            ui.small("Чтобы ограничить движение, назначьте цели на вкладке «Пары».");
        }
        if ui
            .add_enabled(b == original, egui::Button::new("Настроить пары для кости"))
            .clicked()
        {
            self.parts.clear();
            self.parts.insert(node);
            self.owner = Some(node);
            self.filter.clear();
            self.bones = false;
        }
        ui.checkbox(&mut self.show_all, "Показать все хитбоксы");
        action
    }

    pub fn selected(&self) -> impl Iterator<Item = usize> + '_ {
        self.parts.iter().copied()
    }
}
