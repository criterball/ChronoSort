//! "Take a picture of the screen": a whole screen, all of them, one window or an area, now or after a few
//! seconds. ChronoSort steps aside for it. The picture is a PNG file in a folder of the user's choice.

use crate::shell::{Screen, card, folder_row, page, primary};
use crate::{App, bold, colors, icons};
use cs_platform::screens::{self, Area, Shot};
use egui::{Align2, Color32, CursorIcon, FontId, Key, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, pos2, vec2};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, serde::Serialize, serde::Deserialize)]
enum What {
    #[default]
    Screen,
    All,
    Window,
    Area,
}

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct Prefs {
    what: What,
    /// Seconds to wait.
    wait: u64,
    /// Empty: "Screen pictures" in Pictures.
    folder: String,
}

enum Got {
    File(PathBuf),
    /// The whole desktop, to choose an area of.
    Choose(Shot),
}

struct Choose {
    shot: Shot,
    tex: egui::TextureHandle,
    from: Option<Pos2>,
}

#[derive(Default)]
pub struct Capture {
    prefs: Option<Prefs>,
    job: Option<Receiver<Result<Got, String>>>,
    choose: Option<Choose>,
    error: Option<String>,
}

const WAITS: [(u64, &str); 4] = [(0, "At once"), (3, "3 seconds"), (5, "5 seconds"), (10, "10 seconds")];

impl Capture {
    pub fn popup(&self) -> bool {
        self.choose.is_some()
    }

    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    pub fn state_text(&self) -> String {
        format!(
            "capture.busy={} capture.choose={:?} capture.error={:?}",
            self.busy(),
            self.choose.as_ref().map(|c| (c.shot.w, c.shot.h)),
            self.error
        )
    }
}

/// "Screenshot 2026-12-25 143205.png", with a number after it when that is taken; never over another file.
fn save(dir: &Path, unix: i64, s: &Shot) -> Result<PathBuf, String> {
    use image::ImageEncoder;
    let (y, m, d, h, mi, sec) = cs_model::civil::from_unix(unix);
    let base = format!("Screenshot {y}-{m:02}-{d:02} {h:02}{mi:02}{sec:02}");
    let fail = |e: std::io::Error| format!("Could not save in {}: {e}", dir.display());
    std::fs::create_dir_all(dir).map_err(fail)?;
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(&s.rgb, s.w, s.h, image::ExtendedColorType::Rgb8)
        .map_err(|e| e.to_string())?;
    for n in 1..1000 {
        let p = dir.join(if n == 1 { format!("{base}.png") } else { format!("{base} ({n}).png") });
        match std::fs::File::create_new(&p) {
            Ok(mut f) => {
                use std::io::Write;
                if let Err(e) = f.write_all(&png).and_then(|()| f.sync_all()) {
                    drop(f);
                    let _ = std::fs::remove_file(&p); // our own half file
                    return Err(fail(e));
                }
                return Ok(p);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(fail(e)),
        }
    }
    Err("There are too many pictures with this name.".into())
}

fn now() -> i64 {
    cs_app::now_unix() + i64::from(cs_platform::local_utc_offset_min()) * 60
}

/// A part of a picture; `a` lies inside it.
fn cut(s: &Shot, a: Area) -> Shot {
    let line = s.w as usize * 3;
    let (x, w) = (a.x as usize * 3, a.w as usize * 3);
    let rgb = s.rgb.chunks_exact(line).skip(a.y as usize).take(a.h as usize).flat_map(|l| &l[x..x + w]).copied();
    Shot { w: a.w as u32, h: a.h as u32, rgb: rgb.collect() }
}

/// `test`: only this part (our own window) is taken, and the window stays where it is.
fn take(what: What, wait: u64, here: (i32, i32), test: Option<Area>) -> Result<Shot, String> {
    let aside = test.is_none() && screens::step_aside();
    // The window needs a moment to go down to the taskbar.
    std::thread::sleep(Duration::from_secs(wait) + Duration::from_millis(if aside { 450 } else { 0 }));
    let all = screens::screens();
    let r = (|| {
        let whole = screens::whole(&all).ok_or("Pictures of the screen can only be taken on Windows for now.")?;
        let a = match (test, what) {
            (Some(a), _) => a,
            (_, What::All | What::Area) => whole,
            (_, What::Screen) => all.iter().find(|s| s.area.has(here.0, here.1)).unwrap_or(&all[0]).area,
            (_, What::Window) => screens::front_window()
                .ok_or("There was no other window. Open the window you want first, or choose to wait a few seconds.")?,
        };
        let a = a.inside(&whole).ok_or("That window is not on the screen.")?;
        screens::capture(a).map_err(|e| e.to_string())
    })();
    if aside {
        screens::come_back();
    }
    r
}

fn dir(p: &Prefs, data: &Path) -> PathBuf {
    if !p.folder.trim().is_empty() {
        return PathBuf::from(p.folder.trim());
    }
    let pictures = cs_platform::known_folders().into_iter().find(|k| k.id == "pictures");
    pictures.map_or_else(|| data.to_path_buf(), |k| k.path).join("Screen pictures")
}

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    let ctx = ui.ctx().clone();
    let mut s = std::mem::take(&mut app.capture);
    let mut p = s.prefs.take().unwrap_or_else(|| crate::settings::load(&app.data_root, "capture"));
    let to = dir(&p, &app.data_root);
    if let Some(r) = s.job.as_ref().and_then(|j| j.try_recv().ok()) {
        s.job = None;
        match r {
            Ok(Got::File(f)) => open(app, &f),
            Ok(Got::Choose(shot)) => {
                let most = ctx.input(|i| i.max_texture_side) as u32;
                let img = image::RgbImage::from_raw(shot.w, shot.h, shot.rgb.clone()).unwrap_or_default();
                let img = if shot.w.max(shot.h) > most { image::imageops::thumbnail(&img, most, most) } else { img };
                let c = egui::ColorImage::from_rgb([img.width() as usize, img.height() as usize], &img);
                let tex = ctx.load_texture("screen-picture", c, egui::TextureOptions::LINEAR);
                s.choose = Some(Choose { shot, tex, from: None });
            }
            Err(e) => s.error = Some(e),
        }
    }
    let before = (p.what, p.wait, p.folder.clone());
    page(ui, "capture", 760.0, |ui| {
        ui.label(RichText::new("Take a picture of the screen").font(bold(26.0)));
        ui.label(
            RichText::new("ChronoSort goes out of the way first. The picture stays on this PC.").color(colors::muted()),
        );
        ui.add_space(12.0);
        card(ui, |ui| {
            ui.label(RichText::new("What").font(bold(18.0)));
            let several = app.other.screens.len() > 1;
            for (w, name, hint) in [
                (
                    What::Screen,
                    if several { "This screen" } else { "The whole screen" },
                    "Everything you can see on it",
                ),
                (What::All, "All screens", "Everything, side by side in one picture"),
                (What::Window, "One window", "The window that is in front when the picture is taken"),
                (What::Area, "An area", "You draw a box around it afterwards"),
            ] {
                if w != What::All || several {
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut p.what, w, name);
                        ui.label(RichText::new(hint).color(colors::muted()).small());
                    });
                }
            }
            ui.add_space(10.0);
            ui.label(RichText::new("When").font(bold(18.0)));
            ui.horizontal(|ui| {
                for (n, name) in WAITS {
                    ui.radio_value(&mut p.wait, n, name);
                }
            });
            ui.label(
                RichText::new("Waiting gives you time to open a menu or to bring a window to the front.")
                    .color(colors::muted())
                    .small(),
            );
            ui.add_space(10.0);
            ui.label(RichText::new("Save in").font(bold(18.0)));
            let mut text = to.display().to_string();
            if folder_row(ui, "capture-folder", &mut text, "Where to save pictures of the screen") {
                p.folder = text;
            }
        });
        ui.add_space(14.0);
        if s.busy() {
            crate::work::wait(ui, crate::work::Tone::Capture, "Taking the picture …");
        } else if primary(ui, true, &format!("{}  Take the picture", icons::CAMERA)) {
            s.error = None;
            let (tx, rx) = channel();
            let (what, wait, to, c) = (p.what, p.wait, dir(&p, &app.data_root), ctx.clone());
            let own = ctx.input(|i| i.viewport().inner_rect).unwrap_or(Rect::ZERO) * ctx.pixels_per_point();
            let here = (own.center().x as i32, own.center().y as i32);
            let set = |v: &str| std::env::var_os(v).is_some();
            let test = (set("CHRONOSORT_DRIVE") && !set("CHRONOSORT_REAL_SCREEN")).then_some(Area {
                x: own.left() as i32,
                y: own.top() as i32,
                w: own.width() as i32,
                h: own.height() as i32,
            });
            std::thread::spawn(move || {
                let r = take(what, wait, here, test).and_then(|s| {
                    if what == What::Area { Ok(Got::Choose(s)) } else { save(&to, now(), &s).map(Got::File) }
                });
                let _ = tx.send(r);
                c.request_repaint();
            });
            s.job = Some(rx);
        }
        if let Some(e) = &s.error {
            ui.add_space(10.0);
            ui.label(RichText::new(format!("{}  {e}", icons::WARNING)).color(colors::amber()));
        }
    });
    if before != (p.what, p.wait, p.folder.clone()) {
        crate::settings::save(&app.data_root, "capture", &p);
    }
    if let Some(mut c) = s.choose.take() {
        match choose(&ctx, &mut c) {
            None => s.choose = Some(c),
            Some(None) => {}
            Some(Some(a)) => match save(&dir(&p, &app.data_root), now(), &cut(&c.shot, a)) {
                Ok(f) => open(app, &f),
                Err(e) => s.error = Some(e),
            },
        }
    }
    s.prefs = Some(p);
    app.capture = s;
}

/// Show the new picture in the viewer, with its folder behind it.
fn open(app: &mut App, f: &Path) {
    let Some(d) = f.parent() else { return };
    app.go(Screen::Browse);
    app.open_folder(d, true);
    let at = app.listing.as_ref().and_then(|l| l.entries.iter().position(|e| e.path == f));
    app.note = Some((format!("Saved as {}", f.display()), std::time::Instant::now()));
    if let Some(i) = at {
        app.selected = Some(i);
        app.anchor = Some(i);
        app.scroll_to = Some(i);
        app.viewer = Some(crate::viewer::Viewer::new(i));
    }
}

/// The frozen desktop fills the window: draw a box on it. `Some(None)`: cancelled.
fn choose(ctx: &egui::Context, c: &mut Choose) -> Option<Option<Area>> {
    let mut out = None;
    egui::Area::new(egui::Id::unique("capture-choose")).order(egui::Order::Foreground).fixed_pos(Pos2::ZERO).show(
        ctx,
        |ui| {
            let all = ctx.content_rect();
            let r = ui.allocate_rect(all, Sense::click_and_drag()).on_hover_cursor(CursorIcon::Crosshair);
            let size = vec2(c.shot.w as f32, c.shot.h as f32);
            let pic = crate::fit(size, all.with_min_y(all.top() + 40.0).shrink(6.0));
            let p = ui.painter();
            p.rect_filled(all, 0.0, Color32::from_gray(18));
            let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            p.image(c.tex.id(), pic, uv, Color32::WHITE);
            let text = "Draw a box around what you want.    Enter: everything    Esc: cancel";
            p.text(
                pos2(all.center().x, all.top() + 21.0),
                Align2::CENTER_CENTER,
                text,
                FontId::proportional(16.0),
                Color32::WHITE,
            );
            if r.drag_started() {
                c.from = ctx.input(|i| i.pointer.press_origin());
            }
            if let (Some(a), Some(b)) = (c.from, ctx.input(|i| i.pointer.latest_pos())) {
                let b = Rect::from_two_pos(pic.clamp(a), pic.clamp(b));
                let dark = Color32::from_black_alpha(130);
                for q in [
                    Rect::from_min_max(pic.min, pos2(pic.right(), b.top())),
                    Rect::from_min_max(pos2(pic.left(), b.bottom()), pic.max),
                    Rect::from_min_max(pos2(pic.left(), b.top()), b.left_bottom()),
                    Rect::from_min_max(b.right_top(), pos2(pic.right(), b.bottom())),
                ] {
                    p.rect_filled(q, 0.0, dark);
                }
                p.rect_stroke(b, 0.0, Stroke::new(2.0, Color32::WHITE), StrokeKind::Outside);
                let a = pixels(b, pic, &c.shot);
                let tag = format!("{} × {}", a.w, a.h);
                p.text(
                    b.left_top() - vec2(0.0, 6.0),
                    Align2::LEFT_BOTTOM,
                    tag,
                    FontId::proportional(15.0),
                    Color32::WHITE,
                );
                if r.drag_stopped() {
                    c.from = None;
                    // A mere click is not a box.
                    if a.w > 3 && a.h > 3 {
                        out = Some(Some(a));
                    }
                }
            }
        },
    );
    let key = |k| ctx.input(|i| crate::pressed(i, k).is_some());
    if key(Key::Escape) {
        out = Some(None);
    } else if key(Key::Enter) {
        out = Some(Some(Area { x: 0, y: 0, w: c.shot.w as i32, h: c.shot.h as i32 }));
    }
    out
}

/// The box `b`, drawn on the picture shown at `pic`, in pixels of the picture.
fn pixels(b: Rect, pic: Rect, s: &Shot) -> Area {
    let k = s.w as f32 / pic.width().max(1.0);
    let at = |v: f32, most: u32| ((v * k).round() as i32).clamp(0, most as i32);
    let (x, y) = (at(b.left() - pic.left(), s.w), at(b.top() - pic.top(), s.h));
    Area { x, y, w: at(b.right() - pic.left(), s.w) - x, h: at(b.bottom() - pic.top(), s.h) - y }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_box_is_cut_out_and_saved() {
        // Red tells the column, green the line.
        let rgb = (0..20u8).flat_map(|y| (0..40u8).flat_map(move |x| [x, y, 9])).collect();
        let s = Shot { w: 40, h: 20, rgb };
        let pic = Rect::from_min_size(pos2(100.0, 50.0), vec2(20.0, 10.0)); // shown at half size
        let a = pixels(Rect::from_min_max(pos2(105.0, 52.0), pos2(115.0, 55.0)), pic, &s);
        assert_eq!(a, Area { x: 10, y: 4, w: 20, h: 6 });
        let c = cut(&s, a);
        assert_eq!((c.w, c.h, c.rgb.len()), (20, 6, 20 * 6 * 3));
        assert_eq!((&c.rgb[..3], &c.rgb[c.rgb.len() - 3..]), (&[10u8, 4, 9][..], &[29u8, 9, 9][..]));

        let d = std::env::temp_dir().join(format!("cs-capture-{}", std::process::id()));
        let t = cs_model::civil::unix(2026, 12, 25, 14, 32, 5);
        let one = save(&d, t, &c).unwrap();
        let two = save(&d, t, &s).unwrap();
        assert_eq!(one.file_name().unwrap(), "Screenshot 2026-12-25 143205.png");
        assert_eq!(two.file_name().unwrap(), "Screenshot 2026-12-25 143205 (2).png");
        assert_eq!(image::open(&one).unwrap().to_rgb8().into_raw(), c.rgb);
        std::fs::remove_file(one).unwrap();
        std::fs::remove_file(two).unwrap();
        std::fs::remove_dir(d).unwrap();
    }
}
