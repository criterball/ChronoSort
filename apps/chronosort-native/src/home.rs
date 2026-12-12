//! Tools (the Tauri app's Home): big tiles for what ChronoSort does, "Continue where you left off" on a
//! tool that has unfinished work, and an offer to set up the AI parts this PC is suited for (it only opens
//! Settings; nothing is downloaded from here). "Don't ask again" is kept in `ChronoSortData\settings\home.json`.

use crate::shell::Screen;
use crate::{App, bold, colors, icons};
use egui::{Align2, FontId, RichText, Sense, Stroke, StrokeKind, vec2};

#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct HomePrefs {
    pub never_offer_ai: bool,
}

struct Tile {
    to: Screen,
    icon: &'static str,
    title: &'static str,
    text: &'static str,
    key: &'static str,
    main: bool,
}

const TILES: [Tile; 7] = [
    Tile {
        to: Screen::Sort,
        icon: icons::CALENDAR,
        title: "Sort photos into year folders",
        text: "Copy photos and videos into folders like 2005, 2006 … by the date they were taken.",
        key: "Ctrl+1",
        main: true,
    },
    Tile {
        to: Screen::Dups,
        icon: icons::DUPLICATES,
        title: "Find duplicates",
        text: "Find identical copies of the same photo and decide what to do with the extras.",
        key: "Ctrl+2",
        main: true,
    },
    Tile {
        to: Screen::Browse,
        icon: icons::FOLDER,
        title: "Browse files",
        text: "Look through your drives and folders, view and edit photos, tidy up.",
        key: "Ctrl+B",
        main: false,
    },
    Tile {
        to: Screen::People,
        icon: icons::PEOPLE,
        title: "People",
        text: "Name the people in your photos. ChronoSort learns their faces, on this PC only.",
        key: "Ctrl+3",
        main: false,
    },
    Tile {
        to: Screen::Places,
        icon: icons::PIN,
        title: "Add a place",
        text: "Write the town or country into many photos at once, for maps and searching.",
        key: "Ctrl+4",
        main: false,
    },
    Tile {
        to: Screen::Settings,
        icon: icons::SETTINGS,
        title: "Settings",
        text: "The local AI, the thumbnail cache, a portable copy on a USB stick.",
        key: "Ctrl+,",
        main: false,
    },
    Tile {
        to: Screen::Help,
        icon: icons::HELP,
        title: "Help",
        text: "How it works, how your photos are kept safe, and shortcut keys.",
        key: "F1",
        main: false,
    },
];

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    let mut to = None;
    crate::shell::page(ui, "home", 980.0, |ui| {
        ui.vertical_centered(|ui| {
            ui.label(RichText::new("What would you like to do?").font(bold(28.0)));
            ui.add_space(4.0);
            ui.label(
                RichText::new(
                    "Your photos are never changed: ChronoSort makes verified copies, and everything can be undone.",
                )
                .color(colors::MUTED)
                .size(15.5),
            );
        });
        ui.add_space(22.0);
        if crate::migrate::offer(app, ui) {
            to = Some(Screen::Settings);
        }
        offer(app, ui, &mut to);
        let gap = 18.0;
        let w = ui.available_width();
        let half = (w - gap) / 2.0;
        // Two big tiles on top, then the others two across.
        let mut i = 0;
        while i < TILES.len() {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for t in TILES.iter().skip(i).take(2) {
                    if tile(app, ui, t, half) {
                        to = Some(t.to);
                    }
                }
            });
            ui.add_space(gap);
            i += 2;
        }
    });
    if let Some(s) = to {
        app.go(s);
    }
}

fn tile(app: &App, ui: &mut egui::Ui, t: &Tile, w: f32) -> bool {
    let h = if t.main { 132.0 } else { 108.0 };
    let (rect, r) = ui.allocate_exact_size(vec2(w, h), Sense::click());
    let p = ui.painter();
    let hover = r.hovered();
    let fill = if hover { colors::CELL_HOVER } else { colors::PANEL };
    let border = if hover { colors::ACCENT } else { colors::CELL };
    p.rect(rect, 12.0, fill, Stroke::new(1.5, border), StrokeKind::Inside);
    let side = if t.main { 76.0 } else { 64.0 };
    let icon = egui::Rect::from_min_size(rect.min + vec2(22.0, (h - side) / 2.0), vec2(side, side));
    let (bg, fg) = if t.main { (colors::ACCENT, egui::Color32::WHITE) } else { (colors::CELL, colors::ACCENT) };
    p.rect_filled(icon, 16.0, bg);
    p.text(icon.center(), Align2::CENTER_CENTER, t.icon, FontId::proportional(side * 0.5), fg);
    let x = icon.right() + 18.0;
    let tw = rect.right() - x - 70.0;
    let title_size = if t.main { 21.0 } else { 19.0 };
    let mut y = rect.top() + if t.main { 26.0 } else { 18.0 };
    let title = p.layout(t.title.into(), bold(title_size), colors::TEXT, tw);
    p.galley(egui::pos2(x, y), title.clone(), colors::TEXT);
    y += title.size().y + 6.0;
    let text = p.layout(t.text.into(), FontId::proportional(14.5), colors::MUTED, tw + 50.0);
    p.galley(egui::pos2(x, y), text.clone(), colors::MUTED);
    y += text.size().y + 6.0;
    if app.in_progress(t.to) {
        let g = p.layout_no_wrap("Continue where you left off".into(), FontId::proportional(13.0), colors::TEXT);
        let chip = egui::Rect::from_min_size(egui::pos2(x, y), g.size() + vec2(16.0, 6.0));
        if chip.bottom() < rect.bottom() {
            p.rect_filled(chip, 9.0, colors::ACCENT.gamma_multiply(0.45));
            p.galley(chip.min + vec2(8.0, 3.0), g, colors::TEXT);
        }
    }
    // The shortcut, top right.
    let k = p.layout_no_wrap(t.key.into(), FontId::monospace(12.0), colors::MUTED);
    let kr = egui::Rect::from_min_size(
        egui::pos2(rect.right() - 14.0 - k.size().x - 12.0, rect.top() + 12.0),
        k.size() + vec2(12.0, 4.0),
    );
    p.rect_stroke(kr, 5.0, Stroke::new(1.0, colors::CELL_HOVER), StrokeKind::Inside);
    p.galley(kr.min + vec2(6.0, 2.0), k, colors::MUTED);
    r.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

/// "Set up the local AI for this PC?" while recommended parts are missing (not on a PC too small for AI).
fn offer(app: &mut App, ui: &mut egui::Ui, to: &mut Option<Screen>) {
    if app.home_prefs.never_offer_ai || app.home_later {
        return;
    }
    let Some(o) = &app.ai.overview else { return };
    if o.assessment.tier == cs_ai::Tier::Metadata {
        return;
    }
    let missing = o.missing_recommended();
    if missing.is_empty() {
        return;
    }
    let bytes: u64 = missing.iter().map(|p| p.approx_bytes).sum();
    let names: Vec<&str> = missing.iter().map(|p| p.pack.name.as_str()).collect();
    let text = format!(
        "It can recognise faces and read dates on old prints, entirely on this PC; your photos never leave it. \
         Still needed: {} (about {}, downloaded once).",
        names.join(", "),
        crate::shell::bytes(bytes)
    );
    let mut later = false;
    let mut never = false;
    egui::Frame::new()
        .fill(colors::PANEL)
        .stroke(Stroke::new(1.5, colors::ACCENT))
        .corner_radius(10.0)
        .inner_margin(16.0)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                ui.label(RichText::new(icons::AI).size(30.0).color(colors::ACCENT));
                ui.add_space(8.0);
                ui.vertical(|ui| {
                    ui.label(RichText::new("Set up the local AI for this PC?").font(bold(16.0)));
                    ui.label(RichText::new(text).color(colors::MUTED));
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        let b = egui::Button::new(
                            RichText::new("  Set up AI…  ").font(bold(16.0)).color(egui::Color32::WHITE),
                        )
                        .fill(colors::ACCENT);
                        if ui.add(b).clicked() {
                            *to = Some(Screen::Settings);
                        }
                        if ui.button("Not now").clicked() {
                            later = true;
                        }
                        if ui.small_button("Don't ask again").clicked() {
                            never = true;
                        }
                    });
                });
            });
        });
    ui.add_space(22.0);
    if later {
        app.home_later = true;
    }
    if never {
        app.home_prefs.never_offer_ai = true;
        crate::settings::save(&app.data_root, "home", &app.home_prefs);
    }
}
