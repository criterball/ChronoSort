//! The screens of this PC: photos in the right colours for the screen the window is on, and the selected photo
//! large on a second screen (F12).

use crate::shell::card;
use crate::{App, bold, colors, icons};
use cs_platform::screens::{Screen, screens};
use cs_thumb::colour;
use egui::{Color32, Rect, RichText, ViewportBuilder, ViewportCommand, ViewportId, pos2};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

/// A photo as it was at that time (a changed file is another one).
type Photo = (PathBuf, i64);
type Order = (Photo, u32, colour::Screen);
type Ready = (Photo, Option<egui::ColorImage>);

#[derive(Default)]
pub struct Other {
    pub screens: Vec<Screen>,
    /// The one with the window on it.
    here: usize,
    looked: Option<(Instant, Rect)>,
    worker: Option<(Sender<Order>, Receiver<Ready>)>,
    asked: Option<Photo>,
    shown: Option<(Photo, Option<egui::TextureHandle>)>,
}

fn driven() -> bool {
    std::env::var_os("CHRONOSORT_DRIVE").is_some()
}

fn colours(s: &Screen) -> colour::Screen {
    colour::Screen::new(s.profile.as_ref().and_then(|p| std::fs::read(p).ok()).as_deref())
}

impl Other {
    /// The number of another screen than the one with the window.
    pub fn other(&self) -> Option<usize> {
        (0..self.screens.len()).find(|&i| i != self.here)
    }

    pub fn here(&self) -> usize {
        self.here
    }

    pub fn state_text(&self) -> String {
        format!(
            "screens={} screens.here={} screens.special={} second={:?}",
            self.screens.len(),
            self.here,
            colour::screen().is_special(),
            self.shown.as_ref().map(|s| (s.0.0.file_name().map(|n| n.to_string_lossy().into_owned()), s.1.is_some()))
        )
    }
}

/// Go to full screen (`other`: on the other screen, if there is one).
pub fn fill_screen(app: &App, ctx: &egui::Context, other: bool) {
    ctx.send_viewport_cmd(match app.other.other().filter(|_| other) {
        Some(i) => ViewportCommand::SetMonitor(i),
        None => ViewportCommand::Fullscreen(true),
    });
}

/// Every frame: where is the window, and what goes on the second screen.
pub fn update(app: &mut App, ctx: &egui::Context) {
    look(app, ctx);
    second(app, ctx);
}

fn look(app: &mut App, ctx: &egui::Context) {
    let Some(at) = ctx.input(|i| i.viewport().outer_rect) else { return };
    let at = at * ctx.pixels_per_point();
    let o = &mut app.other;
    if o.looked.is_some_and(|(t, r)| r == at && t.elapsed() < Duration::from_secs(10)) {
        return;
    }
    o.looked = Some((Instant::now(), at));
    o.screens = screens();
    let c = at.center();
    if let Some(i) = o.screens.iter().position(|s| s.area.has(c.x as i32, c.y as i32)) {
        o.here = i;
    }
    let now = match o.screens.get(o.here) {
        Some(s) if app.app_prefs.screen_colours => colours(s),
        _ => colour::Screen::default(),
    };
    if now != colour::screen() {
        colour::set_screen(now);
        // Every picture again, in the new colours.
        app.loader.new_generation();
        app.textures.clear();
        app.tex_order.clear();
        ctx.request_repaint();
    }
}

/// The photo the user is looking at.
fn current(app: &App) -> Option<Photo> {
    let i = match &app.viewer {
        Some(v) => v.index,
        None if app.screen == crate::shell::Screen::Browse => app.selected?,
        None => return None,
    };
    let e = app.listing.as_ref()?.entries.get(i)?;
    e.kind.has_thumbnail().then(|| (e.path.clone(), e.modified))
}

fn second(app: &mut App, ctx: &egui::Context) {
    let other = app.other.other();
    // A driven test may do it with one screen, in a small window.
    if !app.app_prefs.second_screen || app.slideshow.is_some() || (other.is_none() && !driven()) {
        app.other.shown = None;
        app.other.asked = None;
        return;
    }
    let want = current(app);
    let (side, colours_there) = match other.map(|i| &app.other.screens[i]) {
        Some(s) if app.app_prefs.screen_colours => (s.area.w.max(s.area.h) as u32, colours(s)),
        Some(s) => (s.area.w.max(s.area.h) as u32, colour::Screen::default()),
        None => (1280, colour::Screen::default()),
    };
    let o = &mut app.other;
    let (tx, rx) = o.worker.get_or_insert_with(|| start(ctx.clone()));
    if let Some(w) = &want
        && o.asked.as_ref() != Some(w)
    {
        let _ = tx.send((w.clone(), side.clamp(640, 8192), colours_there));
        o.asked = want.clone();
    }
    while let Ok((p, img)) = rx.try_recv() {
        if o.asked.as_ref() == Some(&p) {
            let tex = img.map(|i| ctx.load_texture("second-screen", i, egui::TextureOptions::LINEAR));
            o.shown = Some((p, tex));
        }
    }
    let mut b = ViewportBuilder::default().with_title("ChronoSort: the photo").with_active(false);
    b = match other {
        // Clicks go through, so the keys always belong to the main window.
        Some(i) => b.with_decorations(false).with_taskbar(false).with_mouse_passthrough(true).with_monitor(i),
        None => b.with_inner_size([480.0, 320.0]),
    };
    ctx.show_viewport_immediate(ViewportId::from_hash_of("second-screen"), b, |ui, _| {
        let all = ui.ctx().content_rect();
        ui.painter().rect_filled(all, 0.0, Color32::BLACK);
        if let Some((_, Some(t))) = &o.shown {
            // Small pictures are not blown up beyond their pixels.
            let size = t.size_vec2() / ui.ctx().pixels_per_point();
            let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            ui.painter().image(t.id(), crate::fit(size, all), uv, Color32::WHITE);
        }
    });
}

/// Loads the photos for the second screen, always the newest wish first.
fn start(ctx: egui::Context) -> (Sender<Order>, Receiver<Ready>) {
    let (tx, orders) = channel::<Order>();
    let (out, rx) = channel();
    std::thread::spawn(move || {
        while let Ok(mut o) = orders.recv() {
            while let Ok(newer) = orders.try_recv() {
                o = newer;
            }
            let (photo, side, screen) = o;
            let img = std::panic::catch_unwind(|| {
                cs_thumb::load_for(&photo.0, crate::browse::real_format(&photo.0), side, &screen).ok()
            });
            let img = img.ok().flatten().map(|i| {
                let i = i.to_rgb8();
                egui::ColorImage::from_rgb([i.width() as usize, i.height() as usize], &i)
            });
            if out.send((photo, img)).is_err() {
                return;
            }
            ctx.request_repaint();
        }
    });
    (tx, rx)
}

/// F12, or the box in Settings.
pub fn switch(app: &mut App) {
    let one = app.other.other().is_none();
    let on = !app.app_prefs.second_screen;
    app.app_prefs.second_screen = on;
    crate::settings::save(&app.data_root, "app", &app.app_prefs);
    let text = match (on, one) {
        (true, true) => "Only one screen is connected. The photo appears on a second one as soon as there is one.",
        (true, false) => "The selected photo is shown on the other screen (F12: off).",
        (false, _) => "The other screen is free again.",
    };
    app.note = Some((text.into(), Instant::now()));
}

/// The card in Settings.
pub fn show(app: &mut App, ui: &mut egui::Ui) {
    let small = |t: String| RichText::new(t).color(colors::muted()).small();
    card(ui, |ui| {
        ui.label(RichText::new("Screens").font(bold(18.0)));
        for (i, s) in app.other.screens.iter().enumerate() {
            let name = s.profile.as_ref().and_then(|p| p.file_stem()).map(|n| n.to_string_lossy().into_owned());
            ui.label(format!(
                "{}  Screen {}: {} × {}{}, colours: {}",
                icons::PC,
                i + 1,
                s.area.w,
                s.area.h,
                if s.main { ", the main one" } else { "" },
                name.unwrap_or_else(|| "standard (sRGB)".into())
            ));
        }
        ui.add_space(6.0);
        let mut on = app.app_prefs.screen_colours;
        if ui.checkbox(&mut on, "Show photos in the measured colours of the screen").changed() {
            app.app_prefs.screen_colours = on;
            crate::settings::save(&app.data_root, "app", &app.app_prefs);
            app.other.looked = None;
            app.other.asked = None;
        }
        ui.label(small(
            "Uses the colour profile that Windows has for the screen. Turn it off if photos look wrong. Photos from \
             phones and cameras with more colours than usual are always shown correctly. Videos are not changed."
                .into(),
        ));
        ui.add_space(6.0);
        let mut on = app.app_prefs.second_screen;
        if ui.checkbox(&mut on, "Show the selected photo large on the other screen (F12)").changed() {
            switch(app);
        }
        if app.other.screens.len() < 2 {
            ui.label(small("Now only one screen is connected.".into()));
        }
    });
}
