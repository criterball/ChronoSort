//! Tools (the Tauri app's Home): big tiles for what ChronoSort does, "Continue where you left off" on a
//! tool that has unfinished work, and an offer to set up the AI parts this PC is suited for (it only opens
//! Settings; nothing is downloaded from here). "Don't ask again" is kept in `ChronoSortData\settings\home.json`.

use crate::shell::Screen;
use crate::work::{self, Tone, mix};
use crate::{App, bold, colors, icons};
use egui::{Align2, Color32, FontId, Rect, RichText, Sense, Stroke, StrokeKind, pos2, vec2};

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
    size: Size,
    tone: Tone,
}

#[derive(Clone, Copy, PartialEq)]
enum Size {
    Large,
    Middle,
    Low,
}

const TILES: [Tile; 8] = [
    Tile {
        to: Screen::Sort,
        icon: icons::CALENDAR,
        title: "Sort photos into year folders",
        text: "Copy, move or sort in place, into folders like 2005, 2006 … by the date they were taken.",
        key: "Ctrl+1",
        size: Size::Large,
        tone: Tone::Sort,
    },
    Tile {
        to: Screen::Dups,
        icon: icons::DUPLICATES,
        title: "Find duplicates",
        text: "Find identical copies of the same photo and decide what to do with the extras.",
        key: "Ctrl+2",
        size: Size::Large,
        tone: Tone::Dups,
    },
    Tile {
        to: Screen::Browse,
        icon: icons::FOLDER,
        title: "Browse files",
        text: "Look through your drives and folders, view and edit photos, tidy up.",
        key: "Ctrl+B",
        size: Size::Middle,
        tone: Tone::Browse,
    },
    Tile {
        to: Screen::People,
        icon: icons::PEOPLE,
        title: "People",
        text: "Name the people in your photos. ChronoSort learns their faces, on this PC only.",
        key: "Ctrl+3",
        size: Size::Middle,
        tone: Tone::People,
    },
    Tile {
        to: Screen::Places,
        icon: icons::PIN,
        title: "Add a place",
        text: "Write the town or country into many photos at once, for maps and searching.",
        key: "Ctrl+4",
        size: Size::Middle,
        tone: Tone::Places,
    },
    Tile {
        to: Screen::Capture,
        icon: icons::CAMERA,
        title: "Screen picture",
        text: "Save what the screen or a window shows.",
        key: "Ctrl+5",
        size: Size::Low,
        tone: Tone::Capture,
    },
    Tile {
        to: Screen::Settings,
        icon: icons::SETTINGS,
        title: "Settings",
        text: "Colours, the local AI, a copy for a USB stick.",
        key: "Ctrl+,",
        size: Size::Low,
        tone: Tone::Settings,
    },
    Tile {
        to: Screen::Help,
        icon: icons::HELP,
        title: "Help",
        text: "How it works, and shortcut keys.",
        key: "F1",
        size: Size::Low,
        tone: Tone::Help,
    },
];

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    let mut to = None;
    crate::shell::page(ui, "home", 1060.0, |ui| {
        banner(ui);
        ui.add_space(20.0);
        if crate::migrate::offer(app, ui) {
            to = Some(Screen::Settings);
        }
        offer(app, ui, &mut to);
        const GAP: f32 = 16.0;
        let w = ui.available_width();
        for row in [&TILES[..2], &TILES[2..5], &TILES[5..]] {
            let one = (w - GAP * (row.len() - 1) as f32) / row.len() as f32;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = GAP;
                for t in row {
                    if tile(app, ui, t, one) {
                        to = Some(t.to);
                    }
                }
            });
            ui.add_space(GAP - ui.spacing().item_spacing.y);
        }
    });
    if let Some(s) = to {
        app.go(s);
    }
}

/// The question, and the promise that matters most, on a coloured band.
fn banner(ui: &mut egui::Ui) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 108.0), Sense::hover());
    let p = ui.painter();
    let (a, b) = Tone::Sort.pair();
    // On a light background the colours stay strong: the words on them are white.
    let k = if colors::bg().intensity() > 0.5 { 1.8 } else { 1.0 };
    work::gradient(p, r, 16.0, mix(colors::bg(), a, 0.55 * k), mix(colors::bg(), b, 0.42 * k + 0.2 * (k - 1.0)));
    // Years on the right, fading like old prints.
    let q = p.with_clip_rect(r);
    for (i, y) in ["1998", "2005", "2012", "2019", "2026"].into_iter().enumerate() {
        let c = Color32::from_white_alpha(14 + 9 * i as u8);
        let at = pos2(r.right() - 366.0 + 76.0 * i as f32, r.center().y + if i % 2 == 0 { -20.0 } else { 20.0 });
        if at.x > r.left() + 640.0 {
            q.text(at, Align2::CENTER_CENTER, y, bold(27.0), c);
        }
    }
    let x = r.left() + 26.0;
    p.text(pos2(x, r.top() + 22.0), Align2::LEFT_TOP, "What would you like to do?", bold(28.0), Color32::WHITE);
    let g = p.layout(
        format!("{}  Your photos are safe: verified copies, and everything can be undone.", icons::LOCK),
        FontId::proportional(15.5),
        Color32::from_rgb(0xe4, 0xea, 0xf6),
        r.width() - 52.0,
    );
    p.galley(pos2(x, r.top() + 64.0), g, Color32::WHITE);
}

fn tile(app: &App, ui: &mut egui::Ui, t: &Tile, w: f32) -> bool {
    let h = match t.size {
        Size::Large => 164.0,
        Size::Middle => 176.0,
        Size::Low => 84.0,
    };
    let (home, r) = ui.allocate_exact_size(vec2(w, h), Sense::click());
    let warm = ui.ctx().animate_bool_with_time(r.id, r.hovered() || r.has_focus(), 0.14);
    let p = ui.painter();
    let rect = home.translate(vec2(0.0, -3.0 * warm));
    let (a, b) = t.tone.pair();
    // A shadow in its own colour while the mouse is on it.
    for i in 1..=5 {
        let c = mix(a, b, 0.5).gamma_multiply(0.05 * warm);
        p.rect_filled(rect.translate(vec2(0.0, 5.0)).expand(i as f32 * 2.5), 14.0 + i as f32 * 2.5, c);
    }
    work::gradient(
        p,
        rect,
        14.0,
        mix(colors::panel(), a, 0.17 + 0.10 * warm),
        mix(colors::panel(), b, 0.04 + 0.08 * warm),
    );
    work::edge(p, rect, 14.0, t.tone, 0.35 + 0.65 * warm);
    let (side, pad) = match t.size {
        Size::Large => (76.0, 24.0),
        Size::Middle => (52.0, 18.0),
        Size::Low => (48.0, 18.0),
    };
    let top = if t.size == Size::Middle { pad } else { (h - side) / 2.0 };
    let icon = Rect::from_min_size(rect.min + vec2(pad, top), vec2(side, side));
    work::gradient(p, icon, side * 0.25, a, b);
    p.text(icon.center(), Align2::CENTER_CENTER, t.icon, FontId::proportional(side * 0.52), Color32::WHITE);
    // The shortcut, top right.
    let k = p.layout_no_wrap(t.key.into(), FontId::proportional(12.5), colors::muted());
    let kr = Rect::from_min_size(pos2(rect.right() - 26.0 - k.size().x, rect.top() + 12.0), k.size() + vec2(14.0, 5.0));
    p.rect(kr, 6.0, colors::bg().gamma_multiply(0.5), Stroke::new(1.0, colors::cell_hover()), StrokeKind::Inside);
    p.galley(kr.min + vec2(7.0, 2.5), k, colors::muted());
    // Words: next to the icon, on the middle tiles below it.
    let (x, tw) = match t.size {
        Size::Middle => (icon.left(), rect.width() - 2.0 * pad),
        _ => (icon.right() + 18.0, rect.right() - icon.right() - 36.0),
    };
    let size = [21.0, 18.5, 17.0][t.size as usize];
    let first = if t.size == Size::Middle { tw } else { tw - kr.width() - 6.0 };
    let title = p.layout(t.title.into(), bold(size), colors::text(), first);
    let text = p.layout(t.text.into(), FontId::proportional(14.5), colors::muted(), tw);
    let now = app.work_of(t.to);
    let chip = match now {
        Some(Some(f)) => Some(format!("At work: {:.0}%", (f * 100.0).floor())),
        Some(None) => Some("At work …".to_string()),
        None if app.in_progress(t.to) => Some("Continue where you left off".to_string()),
        None => None,
    };
    let tall = title.size().y + 5.0 + text.size().y + if chip.is_some() && t.size == Size::Large { 32.0 } else { 0.0 };
    let mut y = if t.size == Size::Middle { icon.bottom() + 11.0 } else { rect.center().y - tall / 2.0 };
    let th = title.size().y;
    p.galley(pos2(x, y), title, colors::text());
    y += th + 5.0;
    let xh = text.size().y;
    p.galley(pos2(x, y), text, colors::muted());
    y += xh + 8.0;
    if let Some(c) = chip {
        let g = p.layout_no_wrap(c, bold(13.0), Color32::WHITE);
        // On the middle tiles it sits beside the icon, where there is always room.
        let at = if t.size == Size::Large { pos2(x, y) } else { pos2(icon.right() + 12.0, icon.bottom() - 24.0) };
        let c = Rect::from_min_size(at, g.size() + vec2(20.0, 8.0));
        if t.size != Size::Low {
            work::gradient(p, c, 12.0, a, b);
            p.galley(c.min + vec2(10.0, 4.0), g, Color32::WHITE);
        }
    }
    if let Some(part) = now {
        // How far it is, as a ring on the corner of the icon.
        let clock = (ui.input(|i| i.time) % 3600.0) as f32;
        let c = icon.right_top();
        p.circle_filled(c, 15.0, colors::panel());
        work::ring(p, c, 10.0, t.tone, part.unwrap_or(0.5 + 0.4 * (clock * 2.0).sin()));
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
    }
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
        .fill(colors::panel())
        .stroke(Stroke::new(1.5, colors::accent()))
        .corner_radius(10.0)
        .inner_margin(16.0)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                ui.label(RichText::new(icons::AI).size(30.0).color(colors::accent()));
                ui.add_space(8.0);
                ui.vertical(|ui| {
                    ui.label(RichText::new("Set up the local AI for this PC?").font(bold(16.0)));
                    ui.label(RichText::new(text).color(colors::muted()));
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        let b = egui::Button::new(
                            RichText::new("  Set up AI…  ").font(bold(16.0)).color(colors::on_accent()),
                        )
                        .fill(colors::accent());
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
