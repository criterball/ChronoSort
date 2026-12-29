//! The colours of the app: one palette for each theme, and the one in use now. Photos are always looked at on dark
//! (viewer, compare, slideshow), so with the light theme those screens use the dark palette; `App::ui` switches.

use egui::Color32;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

pub struct Palette {
    pub id: &'static str,
    pub name: &'static str,
    pub hint: &'static str,
    pub light: bool,
    bg: Color32,
    panel: Color32,
    cell: Color32,
    cell_hover: Color32,
    /// Lines around buttons and boxes to type in.
    border: Color32,
    /// Boxes to type in.
    input: Color32,
    accent: Color32,
    on_accent: Color32,
    text: Color32,
    muted: Color32,
    red_text: Color32,
    green: Color32,
    amber: Color32,
    gold: Color32,
    tag: Color32,
    folder: Color32,
}

impl Palette {
    /// A small picture of this theme.
    pub fn sample(&self, p: &egui::Painter, r: egui::Rect) {
        use egui::{Rect, Stroke, StrokeKind, vec2};
        p.rect_filled(r, 5.0, self.bg);
        p.rect_filled(Rect::from_min_size(r.min, vec2(r.width() * 0.28, r.height())), 5.0, self.panel);
        p.rect_stroke(r, 5.0, Stroke::new(1.0, self.border), StrokeKind::Inside);
        let line = |x: f32, y: f32, w: f32, h: f32, c: Color32| {
            let at = r.min + vec2(r.width() * x, r.height() * y);
            p.rect_filled(Rect::from_min_size(at, vec2(r.width() * w, r.height() * h)), 2.0, c);
        };
        line(0.05, 0.18, 0.18, 0.09, self.folder);
        line(0.05, 0.38, 0.18, 0.07, self.muted);
        line(0.36, 0.16, 0.45, 0.10, self.text);
        line(0.36, 0.36, 0.55, 0.07, self.muted);
        line(0.36, 0.62, 0.26, 0.22, self.accent);
        line(0.68, 0.62, 0.23, 0.22, self.cell);
    }

    /// egui's own widgets in these colours.
    pub fn visuals(&self) -> egui::Visuals {
        let mut v = if self.light { egui::Visuals::light() } else { egui::Visuals::dark() };
        v.panel_fill = self.panel;
        v.selection.bg_fill = self.accent;
        if self.id == THEMES[DARK].id {
            v.override_text_color = Some(self.text);
            return v;
        }
        let line = |c| egui::Stroke::new(1.0, c);
        v.selection.stroke = line(self.on_accent);
        v.hyperlink_color = self.accent;
        v.window_fill = self.panel;
        v.window_stroke = line(self.border);
        v.extreme_bg_color = self.input;
        v.text_edit_bg_color = Some(self.input);
        v.faint_bg_color = self.cell.gamma_multiply(0.5);
        v.code_bg_color = self.cell;
        v.warn_fg_color = self.amber;
        v.error_fg_color = self.red_text;
        let w = &mut v.widgets;
        for (s, fill, edge) in [
            (&mut w.noninteractive, self.panel, self.border),
            (&mut w.inactive, self.cell, self.border),
            (&mut w.hovered, self.cell_hover, self.accent),
            (&mut w.active, self.cell_hover, self.accent),
            (&mut w.open, self.cell_hover, self.border),
        ] {
            (s.bg_fill, s.weak_bg_fill, s.bg_stroke, s.fg_stroke) = (fill, fill, line(edge), line(self.text));
        }
        v
    }
}

const fn c(rgb: u32) -> Color32 {
    Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

pub const DARK: usize = 0;
const LIGHT: usize = 1;

pub static THEMES: [Palette; 5] = [
    Palette {
        id: "dark",
        name: "Dark",
        hint: "Easy on the eyes",
        light: false,
        bg: c(0x1f2124),
        panel: c(0x2a2d31),
        cell: c(0x33363b),
        cell_hover: c(0x3d4147),
        border: c(0x3d4147),
        input: c(0x0a0a0a),
        accent: c(0x3b82f6),
        on_accent: c(0xffffff),
        text: c(0xe8eaed),
        muted: c(0xbac0c7),
        red_text: c(0xff8a80),
        green: c(0x4ac27a),
        amber: c(0xf5a623),
        gold: c(0xffc83d),
        tag: c(0x8ab4ff),
        folder: c(0xe8b53c),
    },
    Palette {
        id: "light",
        name: "Light",
        hint: "Bright and calm; photos stay on dark",
        light: true,
        bg: c(0xf6f5f2),
        panel: c(0xffffff),
        cell: c(0xeceae5),
        cell_hover: c(0xdcd9d1),
        border: c(0xc4c0b6),
        input: c(0xffffff),
        accent: c(0x2357c6),
        on_accent: c(0xffffff),
        text: c(0x1d1f23),
        muted: c(0x565b64),
        red_text: c(0xb3261e),
        green: c(0x18693f),
        amber: c(0x8a5200),
        gold: c(0xb87a00),
        tag: c(0x2357c6),
        folder: c(0xd99a1c),
    },
    Palette {
        id: "navy",
        name: "Navy",
        hint: "Deep blue",
        light: false,
        bg: c(0x132137),
        panel: c(0x1d304d),
        cell: c(0x273d5f),
        cell_hover: c(0x335077),
        border: c(0x3b5a82),
        input: c(0x0c1626),
        accent: c(0xffc46b),
        on_accent: c(0x132137),
        text: c(0xe9f1fb),
        muted: c(0xb4c6dc),
        red_text: c(0xff9a90),
        green: c(0x6fdca6),
        amber: c(0xffb95c),
        gold: c(0xffd166),
        tag: c(0x9cc4ff),
        folder: c(0xe8b53c),
    },
    Palette {
        id: "pastel",
        name: "Darker Pastel",
        hint: "Soft purple-grey",
        light: false,
        bg: c(0x292633),
        panel: c(0x383345),
        cell: c(0x443e53),
        cell_hover: c(0x544c66),
        border: c(0x5e5470),
        input: c(0x1f1c28),
        accent: c(0xf2c48d),
        on_accent: c(0x292633),
        text: c(0xf1eaf4),
        muted: c(0xcbc0d2),
        red_text: c(0xffaaa5),
        green: c(0x9fe0b8),
        amber: c(0xf2b877),
        gold: c(0xf7d488),
        tag: c(0xb9c8ff),
        folder: c(0xe6be78),
    },
    Palette {
        id: "contrast",
        name: "High contrast",
        hint: "Black and yellow, the strongest contrast",
        light: false,
        bg: c(0x000000),
        panel: c(0x000000),
        cell: c(0x1c1c1c),
        cell_hover: c(0x4a4a4a),
        border: c(0xffffff),
        input: c(0x000000),
        accent: c(0xffff00),
        on_accent: c(0x000000),
        text: c(0xffffff),
        muted: c(0xe6e6e6),
        red_text: c(0xff8080),
        green: c(0x3dff8b),
        amber: c(0xffd400),
        gold: c(0xffff00),
        tag: c(0x7fd4ff),
        folder: c(0xffd400),
    },
];

/// "system": light or dark, as Windows is set.
pub const SYSTEM: &str = "system";

static NOW: AtomicUsize = AtomicUsize::new(DARK);

/// The palette for a chosen theme. `photos`: a screen that shows photos large.
pub fn pick(id: &str, system_light: bool, photos: bool) -> usize {
    let i = match id {
        SYSTEM => usize::from(system_light) * LIGHT,
        id => THEMES.iter().position(|t| t.id == id).unwrap_or(DARK),
    };
    if photos && THEMES[i].light { DARK } else { i }
}

pub fn set(i: usize) {
    NOW.store(i.min(THEMES.len() - 1), Relaxed);
}
pub fn now() -> usize {
    NOW.load(Relaxed)
}
fn p() -> &'static Palette {
    &THEMES[now()]
}

macro_rules! colour {
    ($($(#[$m:meta])* $n:ident)*) => { $($(#[$m])* pub fn $n() -> Color32 { p().$n })* };
}
colour! {
    bg panel cell cell_hover border accent
    /// Text on the accent colour.
    on_accent
    text muted
    /// Something is wrong (as text; `RED` is for buttons with white text).
    red_text
    green
    /// Work in progress (header chip), warnings.
    amber
    /// Stars.
    gold
    /// The tag mark.
    tag
    folder
}

/// Buttons that remove or undo, with white text, and the pin on the map.
pub const RED: Color32 = c(0xc62828);
/// Stars and the tag mark on top of a photo.
pub const GOLD_ON_PHOTO: Color32 = c(0xffc83d);
pub const TAG_ON_PHOTO: Color32 = c(0x8ab4ff);

#[cfg(test)]
mod tests {
    use super::*;

    /// Contrast as WCAG counts it.
    fn contrast(a: Color32, b: Color32) -> f32 {
        let l = |c: Color32| {
            let f = |v: u8| {
                let v = f32::from(v) / 255.0;
                if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
            };
            0.2126 * f(c.r()) + 0.7152 * f(c.g()) + 0.0722 * f(c.b())
        };
        let (a, b) = (l(a), l(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn every_theme_can_be_read() {
        for t in &THEMES {
            for (what, fg) in
                [("text", t.text), ("muted", t.muted), ("red", t.red_text), ("green", t.green), ("amber", t.amber)]
            {
                for (on, bg) in [("bg", t.bg), ("panel", t.panel), ("cell", t.cell)] {
                    let k = contrast(fg, bg);
                    assert!(k >= 4.5, "{}: {what} on {on} is only {k:.1}", t.id);
                }
            }
            let k = contrast(t.on_accent, t.accent);
            assert!(k >= 3.5, "{}: text on the accent colour is only {k:.1}", t.id);
            assert!(contrast(t.text, t.input) >= 7.0, "{}", t.id);
        }
        assert!(contrast(Color32::WHITE, RED) >= 4.5);
    }

    #[test]
    fn photos_are_looked_at_on_dark() {
        assert_eq!(pick("light", false, true), DARK);
        assert_eq!(pick("light", false, false), LIGHT);
        assert_eq!((pick(SYSTEM, true, false), pick(SYSTEM, false, false)), (LIGHT, DARK));
        assert_eq!(THEMES[pick("navy", true, true)].id, "navy");
        assert_eq!(pick("no such theme", true, false), DARK);
    }
}
