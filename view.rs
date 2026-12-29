use crate::{Confirm, Edit, Files, Mode};
use anyhow::{Result, ensure};
use eframe::egui::{self, Align2, Color32, FontFamily, FontId, Key, RichText, Ui, pos2, vec2};
use std::fs;

const ACCENT: Color32 = Color32::from_rgb(112, 217, 198);
const DIM: Color32 = Color32::from_rgb(166, 180, 199);

pub fn configure(cc: &eframe::CreationContext<'_>) -> Result<()> {
    let adapter = cc.wgpu_render_state.as_ref().unwrap().adapter.get_info();
    ensure!(
        adapter.backend == wgpu::Backend::Vulkan && adapter.device_type != wgpu::DeviceType::Cpu,
        "Vulkan GPU required"
    );
    let mut fonts = egui::FontDefinitions::empty();
    for (name, path) in [
        ("Sans", "/usr/share/fonts/dejavu/DejaVuSans.ttf"),
        ("Mono", "/usr/share/fonts/dejavu/DejaVuSansMono.ttf"),
        ("Noto", "/usr/share/fonts/noto/NotoSansSC-VF.ttf"),
    ] {
        fonts.font_data.insert(
            name.into(),
            egui::FontData::from_owned(fs::read(path)?).into(),
        );
    }
    fonts
        .families
        .insert(FontFamily::Proportional, vec!["Sans".into(), "Noto".into()]);
    fonts
        .families
        .insert(FontFamily::Monospace, vec!["Mono".into(), "Noto".into()]);
    cc.egui_ctx.set_fonts(fonts);
    cc.egui_ctx.set_theme(egui::Theme::Dark);
    cc.egui_ctx.global_style_mut(|style| {
        style.visuals.panel_fill = Color32::from_rgb(23, 29, 39);
        style.visuals.override_text_color = Some(Color32::from_rgb(229, 234, 245));
        style.spacing.item_spacing = vec2(10., 6.);
        style.spacing.interact_size.y = 26.;
    });
    Ok(())
}

impl Files {
    fn input(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx();
        if self.edit.is_none() {
            let presses = ctx.input(|i| {
                i.events
                    .iter()
                    .filter_map(|e| match e {
                        egui::Event::Key {
                            key,
                            pressed: true,
                            repeat,
                            modifiers,
                            ..
                        } if !repeat || matches!(key, Key::ArrowUp | Key::ArrowDown) => {
                            Some((*key, *modifiers))
                        }
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            });
            for (key, modifiers) in presses {
                if let Err(e) = self.key(ctx, key, modifiers) {
                    self.status = format!("{e:#}");
                }
                if self.edit.is_some() || self.confirm.is_some() {
                    break;
                }
            }
        } else if ctx.input(|i| i.key_pressed(Key::Escape)) {
            if self.dialog.mode == Mode::Save && self.edit == Some(Edit::Save) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            self.edit = None;
        }
    }

    fn prompt(&mut self, ui: &mut Ui, edit: Edit) {
        let title = match edit {
            Edit::Path => "Go to",
            Edit::File => "New file",
            Edit::Folder => "New folder",
            Edit::Rename => "Rename",
            Edit::Save => "Save as",
        };
        ui.horizontal(|ui| {
            ui.colored_label(ACCENT, title);
            let id = ui.make_persistent_id("name");
            if self.focus {
                ui.memory_mut(|m| m.request_focus(id));
                let mut state = egui::text_edit::TextEditState::default();
                use egui::text::{CCursor, CCursorRange};
                state.cursor.set_char_range(Some(CCursorRange::two(
                    CCursor::new(0),
                    CCursor::new(self.text.chars().count()),
                )));
                state.store(ui.ctx(), id);
                self.focus = false;
            }
            let input = ui.add(
                egui::TextEdit::singleline(&mut self.text)
                    .id(id)
                    .desired_width(f32::INFINITY),
            );
            if edit == Edit::Save
                && ui.input(|i| {
                    i.key_pressed(Key::Tab)
                        || i.key_pressed(Key::ArrowDown)
                        || i.events.iter().any(|e| {
                            matches!(e, egui::Event::Key {
                            key: Key::L, pressed:true, modifiers, ..
                        } if modifiers.ctrl)
                        })
                })
            {
                self.dialog.name = self.text.clone();
                self.edit = None;
                if ui.input(|i| i.key_pressed(Key::L)) {
                    let _ = self.begin(Edit::Path);
                }
            } else if input.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                self.edit = None;
                self.status.clear();
                if let Err(error) = self.submit(ui.ctx(), edit) {
                    self.status = format!("{error:#}");
                    self.edit = Some(edit);
                    self.focus = true;
                }
            } else if !input.has_focus() {
                input.request_focus();
            }
        });
    }

    fn heading(&mut self, ui: &mut Ui) {
        let mode = match self.dialog.mode {
            Mode::Manage => "Files",
            Mode::Directory => "Choose folder",
            Mode::Open if self.dialog.multiple => "Open files",
            Mode::Open => "Open file",
            Mode::Save => "Save file",
        };
        ui.horizontal(|ui| {
            ui.heading(RichText::new(mode).color(ACCENT));
            if !self.dialog.title.is_empty() && !self.dialog.title.eq_ignore_ascii_case(mode) {
                ui.add(egui::Label::new(&self.dialog.title).truncate());
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.colored_label(DIM, format!("{} items", self.rows.len()));
                if !self.marks.is_empty() {
                    ui.colored_label(ACCENT, format!("{} marked", self.marks.len()));
                }
                if self.hidden {
                    ui.colored_label(ACCENT, "Hidden on");
                }
            });
        });
        ui.add(
            egui::Label::new(
                RichText::new(self.folder.display().to_string())
                    .monospace()
                    .size(15.),
            )
            .truncate(),
        );
        if let Some((filter, _)) = self.dialog.current_filter() {
            ui.colored_label(DIM, format!("Tab   {filter}"));
        }
        if let Some(edit) = self.edit {
            self.prompt(ui, edit);
        } else if let Some(confirm) = &self.confirm {
            let message = match confirm {
                Confirm::Delete(items) => {
                    let target = if items.len() == 1 {
                        items[0].name().to_owned()
                    } else {
                        format!("{} marked items", items.len())
                    };
                    let recursive = if items.iter().any(|e| e.meta.is_dir()) {
                        " and all contents"
                    } else {
                        ""
                    };
                    format!("Delete {target}{recursive}?")
                }
                Confirm::Replace(item) => format!("Replace {}?", item.name()),
            };
            ui.colored_label(
                Color32::LIGHT_RED,
                format!("Y confirm   N cancel     {message}"),
            );
        } else if self.dialog.mode == Mode::Save {
            ui.colored_label(ACCENT, format!("Ctrl+S   Save as {}", self.dialog.name));
        }
        if !self.status.is_empty() {
            ui.colored_label(Color32::LIGHT_YELLOW, &self.status);
        }
    }

    fn hints(&self, ui: &mut Ui) {
        ui.separator();
        let text = if self.edit == Some(Edit::Save) {
            "Enter  Save     Down  Browse     Ctrl+L  Path     Esc  Cancel"
        } else if self.edit.is_some() {
            "Enter  Apply     Esc  Cancel"
        } else {
            match self.dialog.mode {
                Mode::Manage => {
                    "Enter  Open     Space  Mark     Ctrl+L  Path     Backspace  Up     Ctrl+H  Hidden     F5  Refresh\nCtrl+N  New file     Ctrl+Shift+N  Folder     F2  Rename     Ctrl+C/X/V  Copy/Cut/Paste     Del  Delete\nCtrl+E  Zed     Ctrl+B  HTML     Ctrl+T  Open here in Zed, then Ctrl+\u{60} for Terminal     Esc  Quit"
                }
                Mode::Directory => {
                    "Enter  Browse     Ctrl+Enter  Choose marked or current folder     Ctrl+L  Path     Esc  Cancel"
                }
                Mode::Open if self.dialog.multiple => {
                    "Space  Mark     Enter  Open     Ctrl+L  Path     Backspace  Up     Esc  Cancel"
                }
                Mode::Open => {
                    "Enter  Open     Ctrl+L  Path     Backspace  Up     Ctrl+H  Hidden     Esc  Cancel"
                }
                Mode::Save => {
                    "Enter  Browse     Ctrl+S  Name     Ctrl+L  Path     Backspace  Up     Esc  Cancel"
                }
            }
        };
        ui.colored_label(DIM, text);
    }

    fn listing(&mut self, ui: &mut Ui) {
        let size = ui.available_width();
        let (rect, _) = ui.allocate_exact_size(vec2(size, 22.), egui::Sense::hover());
        for (x, title) in [
            (60., "Name"),
            (size - 236., "Size"),
            (size - 158., "Modified UTC"),
        ] {
            ui.painter().text(
                pos2(rect.left() + x, rect.center().y),
                Align2::LEFT_CENTER,
                title,
                FontId::proportional(13.),
                DIM,
            );
        }
        ui.separator();
        if self.rows.is_empty() {
            ui.colored_label(DIM, "No items");
            return;
        }
        let mut scroll = egui::ScrollArea::vertical().auto_shrink([false, false]);
        let row_height = 26.;
        if self.reveal {
            let stride = row_height + ui.spacing().item_spacing.y;
            scroll = scroll.vertical_scroll_offset(
                (self.cursor as f32 * stride - ui.available_height() / 2.).max(0.),
            );
            self.reveal = false;
        }
        scroll.show_rows(ui, row_height, self.rows.len(), |ui, range| {
            for index in range {
                let row = &self.rows[index];
                let (r, response) = ui.allocate_exact_size(
                    vec2(ui.available_width(), row_height),
                    egui::Sense::click(),
                );
                let active = index == self.cursor;
                if active || response.hovered() {
                    ui.painter().rect_filled(
                        r,
                        5.,
                        if active {
                            Color32::from_rgb(48, 74, 102)
                        } else {
                            Color32::from_rgb(36, 46, 60)
                        },
                    );
                }
                if response.clicked() && self.confirm.is_none() && self.edit.is_none() {
                    self.cursor = index;
                }
                let (kind, color) = if row.meta.is_dir() {
                    ("DIR", ACCENT)
                } else if row.meta.is_symlink() {
                    ("LINK", DIM)
                } else {
                    ("", Color32::from_rgb(232, 237, 245))
                };
                let text = |x, end, value: &str, color, size| {
                    let clip =
                        egui::Rect::from_x_y_ranges(r.left() + x..=r.left() + end, r.y_range());
                    ui.painter().with_clip_rect(clip).text(
                        pos2(r.left() + x, r.center().y),
                        Align2::LEFT_CENTER,
                        value,
                        FontId::proportional(size),
                        color,
                    );
                };
                if self.marks.contains(&index) {
                    text(5., 20., "+", ACCENT, 16.);
                }
                text(22., 58., kind, DIM, 11.);
                text(60., size - 246., row.name(), color, 15.);
                if row.meta.is_file() {
                    text(size - 236., size - 162., &bytes(row.meta.len()), DIM, 13.);
                }
                if let Ok(time) = row.meta.modified() {
                    let date = chrono::DateTime::<chrono::Utc>::from(time);
                    text(
                        size - 158.,
                        size,
                        &date.format("%Y-%m-%d %H:%M").to_string(),
                        DIM,
                        13.,
                    );
                }
            }
        });
    }
}

fn bytes(n: u64) -> String {
    let mut value = n as f64;
    for suffix in ["B", "KiB", "MiB", "GiB", "TiB"] {
        if value < 1024. {
            return if suffix == "B" {
                format!("{n} B")
            } else {
                format!("{value:.1} {suffix}")
            };
        }
        value /= 1024.;
    }
    format!("{value:.1} PiB")
}

impl eframe::App for Files {
    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        self.input(ui);
        egui::Panel::bottom("shortcuts").show(ui, |ui| self.hints(ui));
        egui::CentralPanel::default().show(ui, |ui| {
            self.heading(ui);
            self.listing(ui);
        });
    }

    fn on_exit(&mut self) {
        self.parent.take();
    }
}
