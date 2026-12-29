//! The app around the screens, like the Tauri app's `App.svelte`: which screen is shown, the header on every
//! screen but the File browser (it has its own bar), the main buttons (Browse, Tools, Help, Settings, Exit),
//! the keys that work everywhere, and the question before closing while a job or a download still runs.
//!
//! Keys: Esc back to the File browser · Ctrl+B browser · Ctrl+T Tools · Ctrl+1 Sort into years · Ctrl+2
//! Duplicates · Ctrl+3 People · Ctrl+4 Places · Ctrl+5 Picture of the screen · Ctrl+, Settings · F1 Help · Ctrl+Q exit.

use crate::{App, bold, colors, icons};
use egui::{Color32, Key, RichText};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Screen {
    #[default]
    Browse,
    Tools,
    Sort,
    Dups,
    People,
    Places,
    Capture,
    Settings,
    Help,
}

impl Screen {
    pub fn title(self) -> &'static str {
        match self {
            Screen::Browse => "Browse files",
            Screen::Tools => "Tools",
            Screen::Sort => "Sort into year folders",
            Screen::Dups => "Find duplicates",
            Screen::People => "People",
            Screen::Places => "Add a place",
            Screen::Capture => "Picture of the screen",
            Screen::Settings => "Settings",
            Screen::Help => "Help",
        }
    }
}

impl App {
    /// The thumbnail cache the loader uses (`ChronoSortData\cache`).
    pub fn loader_cache(&self) -> std::path::PathBuf {
        self.data_root.join("cache")
    }

    pub fn go(&mut self, s: Screen) {
        if s != self.screen {
            self.screen = s;
            self.on_screen_shown(s);
        }
    }

    /// What is still running and would stop if ChronoSort closed now (None: nothing).
    pub fn running_work(&self) -> Option<String> {
        if let Some(d) = self.ai.downloading().map(str::to_string) {
            return Some(format!(
                "“{d}” is still downloading.\n\nIf you exit now the download stops. Nothing is lost: next time, \
                 click Download again and it continues where it stopped."
            ));
        }
        let job = self.job.is_some()
            || self.sortflow.busy()
            || self.dups.busy()
            || self.people.busy()
            || self.placescr.busy()
            || self.ask.busy()
            || self.usb.busy()
            || self.settings_scr.busy()
            || self.streets.busy()
            || self.migrate.busy();
        job.then(|| {
            "A job is still running. If you exit now it stops part-way; your originals stay safe and the next \
             run picks up where it left off."
                .to_string()
        })
    }

    pub fn request_exit(&mut self, ctx: &egui::Context) {
        if self.running_work().is_some() {
            self.exit_ask = true;
        } else {
            self.exit_ok = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    /// Keys that work on every screen (not while a dialog, the viewer or a text box has the keyboard).
    pub fn global_keys(&mut self, ctx: &egui::Context) {
        if self.dialog.is_some() || self.exit_ask {
            return;
        }
        let p = |k: Key| ctx.input(|i| crate::pressed(i, k));
        let cmd = |k: Key| p(k).is_some_and(|m| m.command && !m.shift && !m.alt);
        let mut to = None;
        if p(Key::F1).is_some() {
            to = Some(Screen::Help);
        } else if cmd(Key::B) {
            to = Some(Screen::Browse);
        } else if cmd(Key::T) {
            to = Some(Screen::Tools);
        } else if cmd(Key::Comma) {
            to = Some(Screen::Settings);
        } else if cmd(Key::Num1) {
            to = Some(Screen::Sort);
        } else if cmd(Key::Num2) {
            to = Some(Screen::Dups);
        } else if cmd(Key::Num3) {
            to = Some(Screen::People);
        } else if cmd(Key::Num4) {
            to = Some(Screen::Places);
        } else if cmd(Key::Num5) {
            to = Some(Screen::Capture);
        } else if p(Key::Escape).is_some_and(|m| m.is_none())
            && self.screen != Screen::Browse
            && !ctx.text_edit_focused()
            && !self.screen_has_popup()
        {
            to = Some(Screen::Browse);
        }
        if cmd(Key::Q) {
            self.request_exit(ctx);
        }
        if let Some(s) = to {
            self.go(s);
        }
    }

    /// Close requested by the window's own ✕ (or Alt+F4): ask first while something still runs.
    pub fn guard_close(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.viewport().close_requested()) && !self.exit_ok && self.running_work().is_some() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.exit_ask = true;
        }
        if ctx.input(|i| i.viewport().close_requested()) && (self.exit_ok || self.running_work().is_none()) {
            self.ask.stop_engine();
        }
    }

    pub fn exit_question(&mut self, ctx: &egui::Context) {
        if !self.exit_ask {
            return;
        }
        let Some(msg) = self.running_work() else {
            self.exit_ask = false;
            return;
        };
        egui::Modal::new(egui::Id::unique("exit-ask")).show(ctx, |ui| {
            ui.set_width(460.0);
            ui.label(RichText::new(format!("{}  Exit ChronoSort?", icons::WARNING)).font(bold(18.0)));
            ui.add_space(8.0);
            ui.label(msg);
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                let exit = egui::Button::new(RichText::new("  Exit anyway  ").color(Color32::WHITE)).fill(colors::RED);
                if ui.add(exit).clicked() {
                    self.exit_ask = false;
                    self.exit_ok = true;
                    self.ai.cancel();
                    self.ask.stop_engine();
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                if ui.button("Keep working").clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                    self.exit_ask = false;
                }
            });
        });
    }

    /// The right-hand main buttons (drawn right to left): Exit, Settings, Help, Tools and — on the other
    /// screens — Browse.
    pub fn nav_buttons(&mut self, ui: &mut egui::Ui) {
        let exit =
            egui::Button::new(RichText::new(format!(" {}  Exit ", icons::EXIT)).font(bold(16.0)).color(Color32::WHITE))
                .fill(colors::RED);
        if ui.add(exit).on_hover_text("Exit ChronoSort (Ctrl+Q)").clicked() {
            self.request_exit(ui.ctx());
        }
        ui.add_space(6.0);
        let mut to = None;
        for (s, icon, label, tip) in [
            (Screen::Settings, icons::SETTINGS, "Settings", "Settings (Ctrl+,)"),
            (Screen::Help, icons::HELP, "Help", "Help (F1)"),
            (Screen::Tools, icons::TOOLS, "Tools", "Tools: sort, duplicates, people, places (Ctrl+T)"),
            (Screen::Browse, icons::FOLDER, "Browse", "Browse files (Esc, Ctrl+B)"),
        ] {
            if ui.selectable_label(self.screen == s, format!("{icon}  {label}")).on_hover_text(tip).clicked() {
                to = Some(s);
            }
        }
        if let Some(s) = to {
            self.go(s);
        }
    }

    /// The header of every screen except the File browser.
    pub fn header(&mut self, ui: &mut egui::Ui) {
        crate::work::keep(&self.ctx, |t| {
            use crate::work::Tone;
            let s = match t {
                Tone::Sort => Screen::Sort,
                Tone::Dups => Screen::Dups,
                Tone::People => Screen::People,
                _ => Screen::Places,
            };
            self.work_of(s).is_some()
        });
        egui::Panel::top("screen-header").frame(egui::Frame::new().fill(colors::panel()).inner_margin(8.0)).show(
            ui,
            |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let brand = egui::Button::new(
                        RichText::new(format!("{}  ChronoSort", icons::CLOCK)).font(bold(17.0)).color(colors::text()),
                    )
                    .frame(false);
                    if ui.add(brand).on_hover_text("Browse files (Esc)").clicked() {
                        self.go(Screen::Browse);
                    }
                    ui.separator();
                    ui.label(RichText::new(self.screen.title()).color(colors::muted()).size(16.0));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        self.nav_buttons(ui);
                        ui.add_space(10.0);
                        ui.label(
                            RichText::new(format!("{}  Photos stay on this PC", icons::LOCK)).color(colors::green()),
                        )
                        .on_hover_text(
                            "Your photos and videos never leave this PC, and the AI runs on this PC. The \
                                 internet is only used if you choose to download an AI model or a street map.",
                        );
                        if let Some(t) = self.ai.chip_text() {
                            ui.add_space(8.0);
                            if ui
                                .add(
                                    egui::Button::new(RichText::new(self.ai.chip_short()).color(colors::amber()))
                                        .frame(false),
                                )
                                .on_hover_text(format!("{t}. Click to see it in Settings."))
                                .clicked()
                            {
                                self.go(Screen::Settings);
                            }
                        } else if self.running_work().is_some() {
                            ui.add_space(8.0);
                            // Click: to the tool that is at work.
                            let s = [Screen::Sort, Screen::Dups, Screen::People, Screen::Places]
                                .into_iter()
                                .find_map(|s| self.work_of(s).map(|w| (s, w)));
                            let text = match s {
                                Some((s, Some(f))) => format!("{}: {:.0}%", s.title(), (f * 100.0).floor()),
                                Some((s, None)) => format!("{} …", s.title()),
                                None => "Working …".into(),
                            };
                            let b = egui::Button::new(RichText::new(text).color(colors::amber())).frame(false);
                            if ui.add(b).clicked()
                                && let Some((s, _)) = s
                            {
                                self.go(s);
                            }
                            crate::work::wait(ui, crate::work::Tone::Dups, "");
                        }
                    });
                });
            },
        );
    }

    /// Draw the shown screen (everything but the File browser).
    pub fn screen_ui(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        self.header(ui);
        egui::CentralPanel::default().frame(egui::Frame::new().fill(colors::bg()).inner_margin(0.0)).show(ui, |ui| {
            match self.screen {
                Screen::Browse => {}
                Screen::Tools => crate::home::show(self, ui),
                Screen::Sort => crate::sortflow::show(self, ui),
                Screen::Dups => crate::dups::show(self, ui),
                Screen::People => crate::people::show(self, ui),
                Screen::Places => crate::placescr::show(self, ui),
                Screen::Capture => crate::capturescr::show(self, ui),
                Screen::Settings => crate::settingscr::show(self, ui),
                Screen::Help => crate::help::show(self, ui),
            }
        });
        let _ = ctx;
    }

    /// The tool is at work now, and how far it is (if that is known).
    pub fn work_of(&self, s: Screen) -> Option<Option<f32>> {
        match s {
            Screen::Sort => self.sortflow.work(),
            Screen::Dups => self.dups.work(),
            Screen::People => self.people.work(),
            Screen::Places => self.placescr.work(),
            Screen::Settings => (self.ai.downloading().is_some()
                || self.usb.busy()
                || self.settings_scr.busy()
                || self.streets.busy()
                || self.migrate.busy())
            .then_some(None),
            _ => None,
        }
    }

    /// The tool has unfinished work (Home shows "Continue where you left off").
    pub fn in_progress(&self, s: Screen) -> bool {
        match s {
            Screen::Sort => self.sortflow.in_progress(),
            Screen::Dups => self.dups.in_progress(),
            Screen::People => self.people.in_progress(),
            Screen::Places => self.placescr.in_progress(),
            _ => false,
        }
    }

    /// For the test driver: the screens' own state lines.
    pub fn screen_state(&self) -> Vec<String> {
        let mut v = Vec::new();
        v.extend(self.sortflow.state_text());
        v.extend(self.dups.state_text());
        v.extend(self.people.state_text());
        v.extend(self.placescr.state_text());
        v.push(self.usb.state_text());
        v.push(self.migrate.state_text());
        v
    }

    /// A screen-own popup (a confirmation) that Esc should close instead of leaving the screen.
    fn screen_has_popup(&self) -> bool {
        self.sortflow.popup()
            || self.dups.popup()
            || self.people.popup()
            || self.placescr.popup()
            || self.capture.popup()
    }

    fn on_screen_shown(&mut self, s: Screen) {
        match s {
            Screen::Settings => {
                self.ai.refresh(&self.data_root, &self.ctx);
                self.usb.refresh();
                self.settings_scr.refresh();
            }
            Screen::People => self.people.shown(&self.data_root, &self.ctx),
            Screen::Tools if self.ai.overview.is_none() => self.ai.refresh(&self.data_root, &self.ctx),
            _ => {}
        }
    }
}

/// A centred column for the screens' content, at most `max` points wide, scrolling when taller than the window.
pub fn page(ui: &mut egui::Ui, id: &str, max: f32, add: impl FnOnce(&mut egui::Ui)) {
    egui::ScrollArea::vertical().id_salt(id).auto_shrink([false, false]).show(ui, |ui| {
        let w = ui.available_width();
        let inner = max.min(w - 32.0).max(300.0);
        let side = ((w - inner) / 2.0).max(16.0);
        ui.horizontal_top(|ui| {
            ui.add_space(side);
            ui.allocate_ui_with_layout(egui::vec2(inner, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.set_max_width(inner);
                ui.set_min_width(inner);
                ui.add_space(24.0);
                add(ui);
                ui.add_space(32.0);
            });
        });
    });
}

/// A card: a rounded box in the panel colour.
pub fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::new()
        .fill(colors::panel())
        .stroke(egui::Stroke::new(1.0, colors::cell_hover()))
        .corner_radius(10.0)
        .inner_margin(16.0)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// The main "go on" button of a screen (accent colour; Ctrl+Enter presses it).
pub fn primary(ui: &mut egui::Ui, enabled: bool, text: &str) -> bool {
    let b = egui::Button::new(RichText::new(format!("  {text}  ")).font(bold(16.0)).color(colors::on_accent()))
        .fill(colors::accent())
        .min_size(egui::vec2(0.0, 34.0));
    let r = ui.add_enabled(enabled, b);
    let ctrl_enter = enabled && ui.input(|i| crate::pressed(i, Key::Enter).is_some_and(|m| m.command));
    r.clicked() || ctrl_enter
}

/// "12.3 MB" etc. — 1024-based like Explorer and the File browser, so the numbers match.
pub fn bytes(n: u64) -> String {
    crate::browse::human_size(n)
}

/// Pick a folder (the system dialog). `start`: where it opens.
pub fn pick_folder(title: &str, start: Option<&std::path::Path>) -> Option<std::path::PathBuf> {
    let mut d = rfd::FileDialog::new().set_title(title);
    if let Some(s) = start.filter(|s| s.is_dir()) {
        d = d.set_directory(s);
    }
    d.pick_folder()
}

/// A folder row: the path in a text box plus "Choose…".
pub fn folder_row(ui: &mut egui::Ui, id: &str, path: &mut String, title: &str) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        // Room for the "Choose…" button (about 120 points) so the row never runs past the card.
        let w = (ui.available_width() - 136.0).max(120.0);
        changed |= ui.add(egui::TextEdit::singleline(path).id_salt(id).desired_width(w)).changed();
        if ui.button(format!("{}  Choose…", icons::FOLDER)).clicked() {
            let start = std::path::PathBuf::from(path.trim());
            if let Some(p) = pick_folder(title, Some(&start)) {
                *path = p.display().to_string();
                changed = true;
            }
        }
    });
    changed
}

/// An accent-coloured button that is not the screen's main one (Ctrl+Enter does not press it).
pub fn accent(ui: &mut egui::Ui, enabled: bool, text: &str) -> bool {
    let b = egui::Button::new(RichText::new(format!("  {text}  ")).font(bold(15.0)).color(colors::on_accent()))
        .fill(colors::accent());
    ui.add_enabled(enabled, b).clicked()
}

/// A small coloured label (a "chip"). One widget with a known size, so wrapped rows wrap it like a word.
pub fn chip(ui: &mut egui::Ui, text: &str, fg: Color32, tip: Option<&str>) {
    let max = (ui.available_width() - 14.0).max(40.0);
    let g = ui.painter().layout(text.to_string(), egui::FontId::proportional(13.0), fg, max);
    let size = g.size() + egui::vec2(14.0, 4.0);
    let (r, resp) = ui.allocate_exact_size(size, egui::Sense::hover());
    ui.painter().rect_filled(r, 9.0, fg.gamma_multiply(0.18));
    ui.painter().galley(r.min + egui::vec2(7.0, 2.0), g, fg);
    if let Some(t) = tip.filter(|t| !t.is_empty()) {
        resp.on_hover_text(t);
    }
}

/// A number with two lines under it, as on the Overview and Final check.
pub fn stat(ui: &mut egui::Ui, w: f32, n: &str, what: &str, note: &str, colour: Color32) {
    ui.allocate_ui_with_layout(egui::vec2(w, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
        ui.set_width(w);
        card(ui, |ui| {
            ui.label(RichText::new(n).font(bold(28.0)).color(colour));
            ui.label(what);
            if !note.is_empty() {
                ui.label(RichText::new(note).color(colors::muted()).small());
            }
        });
    });
}

/// Paint the cached thumbnail of `path` into `rect` (`cover`: fill and crop, else fit whole). Returns false
/// while it loads or when there is none (the caller may paint a placeholder).
pub fn thumb(app: &mut App, ui: &egui::Ui, path: &std::path::Path, size: u32, rect: egui::Rect, cover: bool) -> bool {
    let key = crate::loader::Key { path: path.to_path_buf(), size, full: false };
    match app.texture(&key) {
        Some(crate::Tex::Ready(t, _)) => {
            let full = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
            if cover {
                let s = t.size_vec2();
                let (ia, ra) = (s.x / s.y, rect.width() / rect.height());
                let uv = if ia > ra {
                    let w = ra / ia;
                    egui::Rect::from_min_max(egui::pos2((1.0 - w) / 2.0, 0.0), egui::pos2((1.0 + w) / 2.0, 1.0))
                } else {
                    let h = ia / ra;
                    egui::Rect::from_min_max(egui::pos2(0.0, (1.0 - h) / 2.0), egui::pos2(1.0, (1.0 + h) / 2.0))
                };
                ui.painter().image(t.id(), rect, uv, Color32::WHITE);
            } else {
                ui.painter().image(t.id(), crate::fit_fill(t.size_vec2(), rect), full, Color32::WHITE);
            }
            true
        }
        _ => false,
    }
}
