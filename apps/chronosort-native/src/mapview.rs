//! The offline map (`cs-map`): drag to move, + and − (or Ctrl + mouse wheel) to zoom. The picture is drawn by a worker
//! thread; until it is ready the last one is shown, moved and stretched. Towns come from the built-in place list.
//! A click gives the position back, so a place can be chosen on the map.

use crate::{colors, icons};
use cs_app::places::{load_places, places_now};
use cs_map::View;
use cs_map::streets::{self, Label};
use egui::{Align2, Color32, FontId, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, TextureHandle, pos2, vec2};
use std::sync::mpsc::{Receiver, channel};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mark {
    Town,
    Area,
    Country,
}

impl Mark {
    /// How much of the world to show around it, in degrees across.
    fn span(self) -> f64 {
        match self {
            Mark::Town => 3.0,
            Mark::Area => 9.0,
            Mark::Country => 45.0,
        }
    }
}

/// What a picture shows: the view and the size in pixels.
type Shot = (View, [u32; 2]);

type Drawn = (Shot, Option<egui::ColorImage>, Vec<Label>);

#[derive(Default)]
pub struct MapView {
    view: Option<View>,
    /// Changes when the map should jump to something new.
    shown: Option<(u64, u64)>,
    tex: Option<(TextureHandle, Shot)>,
    /// Street names for the picture.
    names: Vec<Label>,
    rx: Option<Receiver<Drawn>>,
}

impl MapView {
    pub fn state_text(&self) -> String {
        let v = self.view.map(|v| {
            let (lon, lat) = cs_map::unproject(v.x, v.y);
            format!("{lat:.2},{lon:.2} level {:.1}", v.level())
        });
        format!("map={} map.ready={}", v.unwrap_or_default(), self.tex.is_some() && self.rx.is_none())
    }

    fn draw(&mut self, want: Shot, points: f32, ctx: &egui::Context) {
        if let Some((shot, img, names)) = self.rx.as_ref().and_then(|r| r.try_recv().ok()) {
            self.rx = None;
            if let Some(i) = img {
                self.names = names;
                self.tex = Some((ctx.load_texture("offline-map", i, egui::TextureOptions::LINEAR), shot));
            }
        }
        if self.rx.is_some() || self.tex.as_ref().is_some_and(|t| t.1 == want) {
            return;
        }
        let (tx, rx) = channel();
        self.rx = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let (v, [w, h]) = want;
            let img = cs_map::world().render(&v, w, h, points);
            let img = img.map(|p| egui::ColorImage::from_rgba_premultiplied([w as usize, h as usize], &p));
            let near = View { scale: v.scale * f64::from(points), ..v };
            let names = streets::labels(&near, f64::from(w) / f64::from(points), f64::from(h) / f64::from(points));
            let _ = tx.send((want, img, names));
            ctx.request_repaint();
        });
    }

    /// The map in this size. `dots`: photos (latitude, longitude). Returns a clicked position (latitude, longitude).
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        size: egui::Vec2,
        mark: Option<(f64, f64, Mark)>,
        dots: &[(f64, f64)],
    ) -> Option<(f64, f64)> {
        let ctx = ui.ctx().clone();
        let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
        let (w, h) = (f64::from(rect.width()), f64::from(rect.height()));
        // Jump to a newly chosen place; to the photos when nothing is chosen.
        let key = match mark {
            Some((a, b, _)) => (a.to_bits(), b.to_bits()),
            None => (dots.len() as u64, dots.first().map_or(0, |d| d.0.to_bits())),
        };
        if self.shown != Some(key) || self.view.is_none() {
            self.shown = Some(key);
            let all: Vec<(f64, f64)> = dots.iter().map(|d| (d.1, d.0)).collect();
            self.view = Some(match mark {
                Some((la, lo, m)) => View::at(lo, la, m.span() / w).kept(w, h),
                None => View::around(&all, w, h).unwrap_or(View::at(10.0, 25.0, 360.0 / w).kept(w, h)),
            });
        }
        let mut v = self.view.unwrap_or(View::at(0.0, 0.0, 1.0)).kept(w, h);
        if resp.dragged() {
            let d = resp.drag_delta();
            v = View { x: v.x - f64::from(d.x) * v.scale, y: v.y - f64::from(d.y) * v.scale, ..v }.kept(w, h);
        }
        if let Some(p) = resp.hover_pos() {
            let z = ui.input(|i| i.zoom_delta());
            if z != 1.0 {
                v = v.zoomed(f64::from(z), f64::from(p.x - rect.left()), f64::from(p.y - rect.top()), w, h);
            }
        }
        let buttons = [(icons::PLUS, 2.0), (icons::MINUS, 0.5)].map(|(icon, f)| {
            let y = if f > 1.0 { 10.0 } else { 46.0 };
            (Rect::from_min_size(rect.right_top() + vec2(-42.0, y), vec2(32.0, 32.0)), icon, f)
        });
        for (n, (r, _, f)) in buttons.iter().enumerate() {
            let tip = if *f > 1.0 { "Closer (also Ctrl + mouse wheel)" } else { "Farther (also Ctrl + mouse wheel)" };
            if ui.interact(*r, resp.id.with(n), Sense::click()).on_hover_text(tip).clicked() {
                v = v.zoomed(*f, w / 2.0, h / 2.0, w, h);
            }
        }
        self.view = Some(v);
        let points = ctx.pixels_per_point();
        let px = [(rect.width() * points).round().max(1.0) as u32, (rect.height() * points).round().max(1.0) as u32];
        self.draw((View { scale: v.scale / f64::from(points), ..v }, px), points, &ctx);

        let p = ui.painter_at(rect);
        let [r, g, b] = cs_map::SEA;
        p.rect_filled(rect, 6.0, Color32::from_rgb(r, g, b));
        let at = |lon: f64, lat: f64| -> Pos2 {
            let (x, y) = v.pixel(lon, lat, w, h);
            rect.min + vec2(x as f32, y as f32)
        };
        if let Some((t, (tv, [tw, th]))) = &self.tex {
            let half = (f64::from(*tw) * tv.scale / 2.0, f64::from(*th) * tv.scale / 2.0);
            let to = |x: f64, y: f64| rect.center() + vec2(((x - v.x) / v.scale) as f32, ((y - v.y) / v.scale) as f32);
            let r = Rect::from_min_max(to(tv.x - half.0, tv.y - half.1), to(tv.x + half.0, tv.y + half.1));
            p.image(t.id(), r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            for l in &self.names {
                let k = r.width() * points / *tw as f32;
                street_name(&p, r.min + vec2(l.x, l.y) * k, l);
            }
        } else {
            p.text(
                rect.center(),
                Align2::CENTER_CENTER,
                "Drawing the map …",
                FontId::proportional(14.0),
                colors::muted(),
            );
        }
        towns(&p, rect, &v, &at);
        for d in dots {
            let c = at(d.1, d.0);
            if rect.expand(8.0).contains(c) {
                // Yellow in every theme: the map is always dark.
                p.circle(c, 4.5, Color32::from_rgb(0xff, 0xc8, 0x3d), Stroke::new(1.5, Color32::from_black_alpha(180)));
            }
        }
        if let Some((la, lo, m)) = mark {
            draw_mark(&p, at(lo, la), m);
        }
        for (r, icon, _) in buttons {
            let over = ui.rect_contains_pointer(r);
            p.rect(
                r,
                6.0,
                if over { colors::cell_hover() } else { colors::panel() },
                Stroke::new(1.0, colors::cell_hover()),
                StrokeKind::Inside,
            );
            p.text(r.center(), Align2::CENTER_CENTER, icon, FontId::proportional(18.0), colors::text());
        }
        if streets_shown(&v) {
            let g = p.layout_no_wrap("© OpenStreetMap contributors".into(), FontId::proportional(11.0), Color32::WHITE);
            let r = Rect::from_min_size(rect.max - g.size() - vec2(10.0, 6.0), g.size());
            p.rect_filled(r.expand2(vec2(5.0, 2.0)), 3.0, Color32::from_black_alpha(150));
            p.galley(r.min, g, Color32::WHITE);
        }
        p.rect_stroke(rect, 6.0, Stroke::new(1.0, colors::cell_hover()), StrokeKind::Inside);
        let c = resp.clicked().then(|| resp.interact_pointer_pos()).flatten()?;
        let (lon, lat) = v.place(f64::from(c.x - rect.left()), f64::from(c.y - rect.top()), w, h);
        Some((lat, lon))
    }

    /// As close as the map goes here, but there are no streets for this region?
    pub fn wants_streets(&self) -> bool {
        self.view.is_some_and(|v| v.scale <= cs_map::NEAREST * 1.01 && !streets_shown(&v))
    }

    /// This place gets chosen by a click on the map: the map does not jump.
    pub fn keep_view(&mut self, lat: f64, lon: f64) {
        self.shown = Some((lat.to_bits(), lon.to_bits()));
    }

    /// The town nearest to a click (within a finger's width on the screen).
    pub fn town_at(&self, lat: f64, lon: f64) -> Option<cs_app::places::Place> {
        let reach = (self.view?.scale * 30.0).max(0.03);
        places_now()?.nearest(lat, lon, reach).cloned()
    }
}

fn streets_shown(v: &View) -> bool {
    let (lon, lat) = cs_map::unproject(v.x, v.y);
    v.level() >= streets::FROM && streets::all().iter().any(|s| s.covers(lon, lat))
}

/// A street name along its street.
fn street_name(p: &egui::Painter, middle: Pos2, l: &Label) {
    let g = p.layout_no_wrap(l.text.clone(), FontId::proportional(11.5), Color32::WHITE);
    let turn = egui::emath::Rot2::from_angle(l.angle);
    let at = middle - turn * (g.size() / 2.0);
    let clear = Color32::from_black_alpha(190);
    for d in [vec2(1.0, 1.0), vec2(-1.0, 1.0), vec2(1.0, -1.0), vec2(-1.0, -1.0)] {
        let t = egui::epaint::TextShape::new(at + d, g.clone(), clear).with_override_text_color(clear);
        p.add(Shape::Text(t.with_angle(l.angle)));
    }
    p.add(Shape::Text(egui::epaint::TextShape::new(at, g, Color32::WHITE).with_angle(l.angle)));
}

/// Dots and names of the biggest towns, as many as fit without touching each other.
fn towns(p: &egui::Painter, rect: Rect, v: &View, at: &dyn Fn(f64, f64) -> Pos2) {
    let Some(list) = places_now() else {
        let ctx = p.ctx().clone();
        load_places(move || ctx.request_repaint());
        return;
    };
    let (w, h) = (f64::from(rect.width()), f64::from(rect.height()));
    let ((x0, y1), (x1, y0)) = (v.place(0.0, 0.0, w, h), v.place(w, h, w, h));
    let clear = Color32::from_black_alpha(200);
    let mut taken: Vec<Rect> = Vec::new();
    for t in list.biggest_in((y0, y1), (x0.max(-180.0), x1.min(180.0)), 160) {
        let c = at(t.lon, t.lat);
        let size = match t.population {
            1_000_000.. => 14.0,
            100_000.. => 12.5,
            _ => 11.5,
        };
        let text = p.layout_no_wrap(t.city.clone(), FontId::proportional(size), Color32::WHITE);
        let r = Rect::from_min_size(c + vec2(5.0, -text.size().y / 2.0), text.size());
        let all = r.union(Rect::from_center_size(c, vec2(6.0, 6.0))).expand(3.0);
        if taken.iter().any(|o| o.intersects(all)) {
            continue;
        }
        taken.push(all);
        p.circle(c, 2.5, Color32::WHITE, Stroke::new(1.0, clear));
        for d in [vec2(1.0, 1.0), vec2(-1.0, 1.0), vec2(1.0, -1.0), vec2(-1.0, -1.0)] {
            p.add(Shape::Text(
                egui::epaint::TextShape::new(r.min + d, text.clone(), clear).with_override_text_color(clear),
            ));
        }
        p.galley(r.min, text, Color32::WHITE);
        if taken.len() >= 45 {
            break;
        }
    }
}

fn draw_mark(p: &egui::Painter, at: Pos2, m: Mark) {
    if m == Mark::Town {
        p.circle_filled(at, 15.0, colors::RED.gamma_multiply(0.25));
        p.circle(at, 6.0, colors::RED, Stroke::new(2.0, Color32::WHITE));
        return;
    }
    // An area or a country: a dashed ring around its rough middle.
    let r = if m == Mark::Country { 36.0 } else { 29.0 };
    p.circle_filled(at, r, colors::RED.gamma_multiply(0.18));
    let on = |k: i32| {
        let a = k as f32 / 28.0 * std::f32::consts::TAU;
        at + vec2(a.cos(), a.sin()) * r
    };
    for k in (0..28).step_by(2) {
        p.line_segment([on(k), on(k + 1)], Stroke::new(2.5, colors::RED));
    }
}
