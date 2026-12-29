//! Help (F1), like the Tauri app's: topics on the left, the text on the right, and the shortcut keys. The text
//! lives in `assets/help.txt` (taken from the Tauri app's Help, adjusted to this app): `## id | Title` starts a
//! section, `- ` a bullet, `1. ` a numbered step, `[[KEYS]]` the key table; inside a line `**bold**`, `*slanted*`
//! and `` `code` ``.

use crate::{App, bold, colors};
use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, FontId, RichText};

const TEXT: &str = include_str!("../assets/help.txt");

/// Shortcut keys of this app: (keys, what). An empty "what" starts a group.
const KEYS: &[(&str, &str)] = &[
    ("F1", "Open this help"),
    ("Esc  or  Ctrl+B", "Back to the File browser (the start screen)"),
    ("Ctrl+T", "Tools (sort, duplicates, people, places)"),
    ("Ctrl+1", "Sort photos into year folders"),
    ("Ctrl+2", "Find duplicates"),
    ("Ctrl+3", "People"),
    ("Ctrl+4", "Add a place"),
    ("Ctrl+5", "Take a picture of the screen"),
    ("Ctrl+,", "Settings"),
    ("F12", "Show the selected photo on the other screen (again: off)"),
    ("Ctrl+Q", "Exit ChronoSort"),
    ("Ctrl+Enter", "Continue to the next step (the main blue button)"),
    ("Enter (in a year box)", "Confirm that year for the photo"),
    ("File browser", ""),
    ("Enter  or  double-click", "Open a folder, or view a photo full screen"),
    ("Backspace  /  Alt+←  /  Alt+→", "Up one folder / back / forward"),
    ("F2  /  F8", "Rename  /  New folder"),
    ("Ctrl+C, Ctrl+X, Ctrl+V", "Copy, cut, paste (never overwrites: a clash gets “(2)”)"),
    ("Del  /  Shift+Del", "Delete (Recycle Bin where the drive has one)  /  Delete permanently"),
    ("Ctrl+Z", "Undo the last change"),
    ("F5", "Refresh"),
    ("P", "Compare the selected 2 to 4 photos side by side"),
    ("1 – 5  /  0", "Give the selected photos 1 to 5 stars  /  remove the stars"),
    ("Q", "Tag or untag the selected files"),
    ("S", "Slideshow from the selected photo"),
    ("F3  /  F4", "Batch: convert / resize copies  /  rename many files"),
    ("Ctrl+D", "Add the open folder to your favourites (or remove it)"),
    ("Ctrl+P", "Print the selected photos (in the viewer: this photo)"),
    ("Full-screen viewer", ""),
    ("← →  or  mouse wheel", "Previous / next photo"),
    ("0  /  1  /  +  /  −", "Fit / actual size / zoom in / zoom out (Ctrl+wheel zooms too)"),
    ("2 – 9", "Zoom to 200 % … 900 %"),
    ("Shift+W  /  Shift+H", "Fit the width / fit the height of the screen"),
    ("Hold the left mouse button", "Magnifier: a lens shows that spot at real size (when the photo is fitted)"),
    ("Ctrl+H", "Histogram (brightness and colours)"),
    ("L  R  H  V", "Rotate left / right, flip left–right / upside down"),
    ("X  /  Ctrl+R  /  Ctrl+S", "Crop / Resize / Save as"),
    ("C", "Colour and light"),
    ("T", "Straighten"),
    ("E", "Retouch: red eye, heal, clone, draw and text"),
    ("F", "Frame and watermark"),
    ("I", "Information (EXIF), with an Edit button"),
    ("Ctrl+1 – 5  /  Ctrl+0  /  Q", "Stars for this photo  /  remove the stars  /  tag or untag"),
    ("Esc", "Back to the browser"),
    ("Check (uncertain dates), large preview", ""),
    ("← →", "Previous / next photo"),
    ("Enter", "Confirm the year (or the suggestion) and go to the next photo"),
    ("Find duplicates", ""),
    ("↑ ↓", "Previous / next set"),
    ("1 – 9", "Keep that copy"),
    ("Space", "Include the set, or leave it alone"),
];

struct Section {
    id: &'static str,
    title: &'static str,
    lines: Vec<&'static str>,
}

fn sections() -> Vec<Section> {
    let mut out: Vec<Section> = Vec::new();
    for line in TEXT.lines() {
        if let Some(h) = line.strip_prefix("## ") {
            let (id, title) = h.split_once(" | ").unwrap_or((h, h));
            out.push(Section { id, title, lines: Vec::new() });
        } else if let Some(s) = out.last_mut() {
            s.lines.push(line);
        }
    }
    out
}

/// One line with **bold**, *slanted* and `code` parts.
fn rich(text: &str, size: f32, color: Color32, wrap: f32) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = wrap;
    let (mut b, mut i, mut c) = (false, false, false);
    let mut buf = String::new();
    let push = |job: &mut LayoutJob, buf: &mut String, b: bool, i: bool, c: bool| {
        if buf.is_empty() {
            return;
        }
        let font = if c {
            FontId::monospace(size - 1.0)
        } else if b {
            bold(size)
        } else {
            FontId::proportional(size)
        };
        let mut f = TextFormat::simple(font, if c { colors::tag() } else { color });
        f.italics = i;
        if c {
            f.background = colors::cell();
        }
        job.append(buf, 0.0, f);
        buf.clear();
    };
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '`' => {
                push(&mut job, &mut buf, b, i, c);
                c = !c;
            }
            '*' if !c && chars.peek() == Some(&'*') => {
                chars.next();
                push(&mut job, &mut buf, b, i, c);
                b = !b;
            }
            '*' if !c => {
                push(&mut job, &mut buf, b, i, c);
                i = !i;
            }
            _ => buf.push(ch),
        }
    }
    push(&mut job, &mut buf, b, i, c);
    job
}

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    let secs = sections();
    let jump_id = egui::Id::unique("help-jump");
    let mut jump: Option<&str> =
        ui.ctx().data(|d| d.get_temp::<String>(jump_id)).and_then(|s| secs.iter().find(|x| x.id == s).map(|x| x.id));
    let _ = app;
    ui.horizontal_top(|ui| {
        let total = ui.available_width();
        let side = ((total - 1100.0) / 2.0).max(12.0);
        ui.add_space(side);
        // Topics.
        ui.allocate_ui_with_layout(
            egui::vec2(230.0, ui.available_height()),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.add_space(24.0);
                for s in &secs {
                    if ui.add(egui::Button::new(RichText::new(s.title).size(15.0)).frame(false)).clicked() {
                        ui.ctx().data_mut(|d| d.insert_temp(jump_id, s.id.to_string()));
                        jump = Some(s.id);
                    }
                }
            },
        );
        ui.add_space(24.0);
        let w = (ui.available_width() - side).clamp(320.0, 780.0);
        egui::ScrollArea::vertical().id_salt("help").auto_shrink([false, false]).show(ui, |ui| {
            ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.set_width(w);
                ui.add_space(24.0);
                ui.label(RichText::new("Help").font(bold(26.0)));
                ui.add_space(8.0);
                for s in &secs {
                    let r = ui.label(RichText::new(s.title).font(bold(19.0)));
                    if jump == Some(s.id) {
                        r.scroll_to_me(Some(egui::Align::TOP));
                        ui.ctx().data_mut(|d| d.remove::<String>(jump_id));
                    }
                    ui.add_space(4.0);
                    for line in &s.lines {
                        if line.trim().is_empty() {
                            ui.add_space(6.0);
                        } else if *line == "[[KEYS]]" {
                            keys(ui);
                        } else if let Some(t) = line.strip_prefix("- ") {
                            ui.horizontal_top(|ui| {
                                ui.add_space(10.0);
                                ui.label(RichText::new("•").size(15.0));
                                para(ui, rich(t, 15.0, colors::text(), w - 40.0));
                            });
                        } else if let Some((n, t)) = line.split_once(". ").filter(|(n, _)| n.parse::<u32>().is_ok()) {
                            ui.horizontal_top(|ui| {
                                ui.add_space(10.0);
                                ui.label(RichText::new(format!("{n}.")).size(15.0));
                                para(ui, rich(t, 15.0, colors::text(), w - 44.0));
                            });
                        } else {
                            para(ui, rich(line, 15.0, colors::text(), w));
                        }
                    }
                    ui.add_space(18.0);
                }
                ui.add_space(30.0);
            });
        });
    });
}

/// A paragraph laid out at exactly the job's wrap width (a Label would re-wrap it to the space left).
fn para(ui: &mut egui::Ui, job: LayoutJob) {
    let g = ui.painter().layout_job(job);
    let (r, _) = ui.allocate_exact_size(g.size(), egui::Sense::hover());
    ui.painter().galley(r.min, g, colors::text());
}

fn keys(ui: &mut egui::Ui) {
    egui::Grid::new("help-keys").num_columns(2).spacing([18.0, 8.0]).striped(true).show(ui, |ui| {
        for (k, what) in KEYS {
            if what.is_empty() {
                ui.label(RichText::new(*k).font(bold(15.0)));
                ui.end_row();
                continue;
            }
            egui::Frame::new()
                .fill(colors::cell())
                .stroke(egui::Stroke::new(1.0, colors::cell_hover()))
                .corner_radius(5.0)
                .inner_margin(egui::Margin::symmetric(8, 2))
                .show(ui, |ui| {
                    ui.label(RichText::new(*k).monospace().size(13.0));
                });
            ui.label(RichText::new(*what).size(14.5));
            ui.end_row();
        }
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_section_has_text() {
        let s = super::sections();
        assert!(s.len() >= 10);
        assert!(s.iter().all(|x| !x.lines.iter().all(|l| l.trim().is_empty())));
        assert!(s.iter().any(|x| x.lines.contains(&"[[KEYS]]")));
    }
}
