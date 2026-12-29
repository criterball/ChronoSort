//! How long work looks, the same in every tool: photos travel through the tool and come out marked, with a bar,
//! the speed, the time left and the time it has been running. `panel` is the large one, `strip` the small one for
//! cards that are full already. The numbers are measured here from "done of total", so a tool only passes those.

use crate::{bold, colors, icons};
use egui::{Align2, Color32, FontId, Mesh, Painter, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui, pos2, vec2};
use std::collections::VecDeque;
use std::f32::consts::{PI, TAU};
use std::time::{Duration, Instant};

/// Each tool has its own two colours (tile, gate, bar).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tone {
    Sort,
    Dups,
    Browse,
    People,
    Places,
    Capture,
    Ai,
    Settings,
    Help,
}

impl Tone {
    pub fn pair(self) -> (Color32, Color32) {
        let c = Color32::from_rgb;
        match self {
            Tone::Sort => (c(0x2f, 0x7b, 0xf5), c(0x7c, 0x4d, 0xf0)),
            Tone::Dups => (c(0xe0, 0x7a, 0x12), c(0xe0, 0x45, 0x6b)),
            Tone::Browse => (c(0x0e, 0x8f, 0xb8), c(0x2b, 0x6f, 0xe0)),
            Tone::People => (c(0x0f, 0x9d, 0x76), c(0x17, 0x84, 0xb4)),
            Tone::Places => (c(0xd9, 0x46, 0x4f), c(0xb4, 0x3c, 0xa8)),
            Tone::Capture => (c(0x4c, 0x8b, 0x2b), c(0x12, 0x86, 0x7a)),
            Tone::Ai => (c(0x8b, 0x4d, 0xf0), c(0xd1, 0x46, 0xb0)),
            Tone::Settings => (c(0x5b, 0x6b, 0x82), c(0x46, 0x54, 0x6a)),
            Tone::Help => (c(0x3f, 0x7f, 0x8f), c(0x4a, 0x60, 0x8a)),
        }
    }
    fn icon(self) -> &'static str {
        match self {
            Tone::Sort => icons::CALENDAR,
            Tone::Dups => icons::DUPLICATES,
            Tone::Browse => icons::FOLDER,
            Tone::People => icons::FACE,
            Tone::Places => icons::PIN,
            Tone::Capture => icons::CAMERA,
            Tone::Ai => icons::AI,
            Tone::Settings => icons::SETTINGS,
            Tone::Help => icons::HELP,
        }
    }
}

pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    a.lerp_to_gamma(b, t.clamp(0.0, 1.0))
}

/// A rounded box whose colour runs from `a` (top left) to `b` (bottom right), with soft edges.
pub fn gradient(p: &Painter, r: Rect, round: f32, a: Color32, b: Color32) {
    if r.width() < 1.0 || r.height() < 1.0 {
        return;
    }
    let round = round.min(r.width() / 2.0).min(r.height() / 2.0);
    let ring = |grow: f32| -> Vec<Pos2> {
        let mut v = Vec::with_capacity(36);
        for (i, c) in [r.right_bottom(), r.left_bottom(), r.left_top(), r.right_top()].into_iter().enumerate() {
            let c = c + vec2(if i == 0 || i == 3 { -round } else { round }, if i < 2 { -round } else { round });
            for k in 0..=8 {
                let w = (i as f32 + k as f32 / 8.0) * PI / 2.0;
                v.push(c + vec2(w.cos(), w.sin()) * (round + grow));
            }
        }
        v
    };
    let at = |q: Pos2| {
        mix(a, b, ((q.x - r.left()) * r.width() + (q.y - r.top()) * r.height()) / r.size().length_sq().max(1.0))
    };
    let (inner, outer) = (ring(-0.5), ring(0.5));
    let n = inner.len() as u32;
    let mut m = Mesh::default();
    m.colored_vertex(r.center(), at(r.center()));
    inner.iter().for_each(|q| m.colored_vertex(*q, at(*q)));
    outer.iter().for_each(|q| m.colored_vertex(*q, Color32::TRANSPARENT));
    for i in 0..n {
        let j = (i + 1) % n;
        m.add_triangle(0, 1 + i, 1 + j);
        m.add_triangle(1 + i, 1 + n + i, 1 + n + j);
        m.add_triangle(1 + i, 1 + n + j, 1 + j);
    }
    p.add(Shape::mesh(m));
}

/// "3 s", "4 min 10 s", "2 h 5 min".
pub fn time(secs: f32) -> String {
    let s = secs.max(0.0).round() as u64;
    match s {
        0..60 => format!("{s} s"),
        60..3600 => format!("{} min {} s", s / 60, s % 60),
        _ => format!("{} h {} min", s / 3600, s % 3600 / 60),
    }
}
/// 1234567 -> "1,234,567".
pub fn count(n: u64) -> String {
    let s = n.to_string();
    let mut o = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            o.push(',');
        }
        o.push(c);
    }
    o
}

/// What a tool tells about its work.
pub struct Job<'a> {
    pub tone: Tone,
    pub title: &'a str,
    /// A line of explanation, or what it is doing just now.
    pub note: &'a str,
    pub done: u64,
    /// 0: not known yet.
    pub total: u64,
    /// "photos", "files"; empty: these are bytes.
    pub unit: &'a str,
}

impl Job<'_> {
    fn part(&self) -> Option<f32> {
        (self.total > 0).then(|| (self.done as f64 / self.total as f64).clamp(0.0, 1.0) as f32)
    }
    fn amount(&self, n: u64) -> String {
        if self.unit.is_empty() { crate::shell::bytes(n) } else { count(n) }
    }
}

/// Measured from outside: when it began and how fast it goes.
#[derive(Clone)]
struct Track {
    start: Instant,
    seen: Instant,
    done: u64,
    total: u64,
    /// (when, done), the last ten seconds.
    marks: VecDeque<(Instant, u64)>,
    /// The part the bar shows: it glides to the real one.
    shown: f32,
}

impl Track {
    fn new(now: Instant, done: u64, total: u64) -> Self {
        Track { start: now, seen: now, done, total, marks: VecDeque::from([(now, done)]), shown: 0.0 }
    }
    /// The same work again, or a new one?
    /// `kept`: the end of this work is told by `keep`, so a pause means the user looked at another screen.
    fn update(&mut self, now: Instant, done: u64, total: u64, kept: bool) {
        let other = done < self.done
            || self.total > 0 && total > 0 && total != self.total
            || !kept && done == 0 && now.duration_since(self.seen) > Duration::from_secs(2);
        if other {
            *self = Track::new(now, done, total);
        }
        (self.seen, self.done, self.total) = (now, done, total);
        if self.marks.back().is_none_or(|m| now.duration_since(m.0) > Duration::from_millis(250)) {
            self.marks.push_back((now, done));
        }
        while self.marks.len() > 2 && now.duration_since(self.marks[1].0) > Duration::from_secs(10) {
            self.marks.pop_front();
        }
    }
    /// Per second, over the last ten seconds.
    fn rate(&self, now: Instant) -> Option<f64> {
        let (t, d) = *self.marks.front()?;
        let secs = now.duration_since(t).as_secs_f64();
        (secs > 0.8 && self.done > d).then(|| (self.done - d) as f64 / secs)
    }
    /// Seconds left; only when there is enough to go by.
    fn left(&self, now: Instant) -> Option<f32> {
        let enough = now.duration_since(self.start) > Duration::from_secs(2) && self.total > self.done;
        enough.then(|| self.rate(now).map(|r| ((self.total - self.done) as f64 / r) as f32)).flatten()
    }
}

/// The large displays, and the work of the tool they belong to.
const KEPT: [(Tone, &[&str]); 4] = [
    (Tone::Sort, &["sort-look", "sort-plan", "sort-run"]),
    (Tone::Dups, &["dups-scan"]),
    (Tone::People, &["people-scan"]),
    (Tone::Places, &["places"]),
];

/// Told in every frame: a tool that is not at work begins its next work from zero. While it is at work its clock
/// goes on, also when another screen is shown.
pub fn keep(ctx: &egui::Context, at_work: impl Fn(Tone) -> bool) {
    for (tone, ids) in KEPT {
        if !at_work(tone) {
            ctx.data_mut(|d| ids.iter().for_each(|id| d.remove::<Track>(egui::Id::unique(("work", *id)))));
        }
    }
}

fn track(ui: &Ui, id: &str, j: &Job) -> Track {
    let kept = KEPT.iter().any(|(_, ids)| ids.contains(&id));
    let now = Instant::now();
    let dt = ui.input(|i| i.stable_dt).min(0.1);
    // Lively enough, and it leaves the computer to the work.
    ui.ctx().request_repaint_after(Duration::from_millis(33));
    ui.ctx().data_mut(|d| {
        let t = d.get_temp_mut_or_insert_with(egui::Id::unique(("work", id)), || Track::new(now, j.done, j.total));
        t.update(now, j.done, j.total, kept);
        let to = j.part().unwrap_or(0.0);
        t.shown = if to < t.shown { to } else { t.shown + (to - t.shown) * (dt * 6.0).min(1.0) };
        t.clone()
    })
}

/// The bar: colours of the tool, a light running along it; a gliding piece while the total is unknown.
fn bar(p: &Painter, r: Rect, tone: Tone, part: Option<f32>, clock: f32) {
    let (a, b) = tone.pair();
    let round = r.height() / 2.0;
    p.rect_filled(r, round, colors::bg());
    let full = match part {
        Some(f) => {
            Rect::from_min_size(r.min, vec2((r.width() * f).max(if f > 0.0 { r.height() } else { 0.0 }), r.height()))
        }
        None => {
            let w = r.width() * 0.28;
            let x = r.left() + (r.width() - w) * (0.5 - 0.5 * (clock * 1.6).cos());
            Rect::from_min_size(pos2(x, r.top()), vec2(w, r.height()))
        }
    };
    gradient(p, full, round, a, b);
    if part.is_some() && full.width() > 40.0 {
        let q = p.with_clip_rect(full.shrink2(vec2(round * 0.6, 0.0)));
        let x = full.left() - 60.0 + (clock * 0.45).fract() * (full.width() + 120.0);
        let mut m = Mesh::default();
        for (dx, alpha) in [(-50.0, 0), (0.0, 70), (50.0, 0)] {
            let c = Color32::from_white_alpha(alpha);
            m.colored_vertex(pos2(x + dx, r.top() + 1.0), c);
            m.colored_vertex(pos2(x + dx, r.bottom() - 1.0), c);
        }
        for i in [0, 2] {
            m.add_triangle(i, i + 1, i + 2);
            m.add_triangle(i + 1, i + 2, i + 3);
        }
        q.add(Shape::mesh(m));
    }
}

/// A small photo with a white frame: sky, sun and a hill, each a little different.
fn photo(p: &Painter, c: Pos2, size: f32, n: u32, alpha: f32) {
    let r = Rect::from_center_size(c, vec2(size, size * 0.78));
    let f = |c: Color32| c.gamma_multiply(alpha);
    p.rect_filled(r.translate(vec2(0.0, 2.0)), 3.0, Color32::from_black_alpha((70.0 * alpha) as u8));
    p.rect_filled(r, 3.0, f(Color32::from_rgb(0xf4, 0xf2, 0xec)));
    let i = r.shrink(size * 0.07);
    let c = Color32::from_rgb;
    let skies = [
        (c(0x6d, 0xb7, 0xf2), c(0xcf, 0xe9, 0xfb), c(0x3f, 0x9a, 0x5d)),
        (c(0xf2, 0x9a, 0x5c), c(0xfb, 0xdc, 0x9e), c(0x7a, 0x4b, 0x72)),
        (c(0x4a, 0x5f, 0xb5), c(0xb9, 0xa7, 0xe0), c(0x2f, 0x55, 0x70)),
        (c(0x58, 0xc2, 0xc0), c(0xe2, 0xf6, 0xe4), c(0xd2, 0xa8, 0x5a)),
    ];
    let (a, b, hill) = skies[n as usize % 4];
    gradient(p, i, 1.0, f(a), f(b));
    p.circle_filled(
        pos2(i.left() + i.width() * (0.25 + 0.12 * (n % 5) as f32), i.top() + i.height() * 0.32),
        size * 0.075,
        f(c(0xff, 0xf3, 0xc4)),
    );
    let top = i.left() + i.width() * (0.35 + 0.1 * (n % 4) as f32);
    p.add(Shape::convex_polygon(
        vec![pos2(i.left(), i.bottom()), pos2(top, i.top() + i.height() * 0.48), i.right_bottom()],
        f(hill),
        Stroke::NONE,
    ));
}

/// The mark a photo carries after the gate.
fn mark(p: &Painter, c: Pos2, tone: Tone, n: u32, alpha: f32) {
    let (a, b) = tone.pair();
    let f = |c: Color32| c.gamma_multiply(alpha);
    if tone == Tone::Sort {
        let year = ["2005", "2012", "1998", "2019", "2023", "2008"][n as usize % 6];
        let r = Rect::from_center_size(c, vec2(38.0, 17.0));
        gradient(p, r, 8.0, f(a), f(b));
        p.text(r.center(), Align2::CENTER_CENTER, year, bold(12.0), f(Color32::WHITE));
        return;
    }
    let r = Rect::from_center_size(c, vec2(20.0, 20.0));
    gradient(p, r, 10.0, f(a), f(b));
    let icon = match tone {
        // Most photos are fine, now and then there is a twin.
        Tone::Dups if !n.is_multiple_of(3) => icons::CHECK,
        Tone::Settings | Tone::Browse | Tone::Help => icons::CHECK,
        t => t.icon(),
    };
    p.text(r.center(), Align2::CENTER_CENTER, icon, FontId::proportional(12.5), f(Color32::WHITE));
}

/// Photos come from the left, pass the gate of the tool and leave with a mark.
fn scene(p: &Painter, r: Rect, tone: Tone, clock: f32) {
    let (a, b) = tone.pair();
    gradient(p, r, 10.0, mix(colors::bg(), a, 0.16), mix(colors::bg(), b, 0.22));
    let p = p.with_clip_rect(r.shrink(1.0));
    let mid = r.center();
    let gap = 92.0;
    let way = clock * 46.0;
    let first = (way / gap).floor() as i64;
    let many = (r.width() / gap).ceil() as i64 + 2;
    for k in 0..many {
        let x = r.left() - gap / 2.0 + k as f32 * gap + way.rem_euclid(gap);
        // Every photo keeps its number, so its picture and its mark, all the way.
        let n = (first - k).rem_euclid(720) as u32;
        let edge = ((x - r.left()).min(r.right() - x) / 60.0).clamp(0.0, 1.0);
        let y = mid.y + (x * 0.018 + n as f32).sin() * 4.0;
        let past = x - mid.x;
        photo(&p, pos2(x, y), 50.0, n, edge);
        if tone == Tone::Dups && n.is_multiple_of(3) {
            photo(&p, pos2(x + 9.0, y - 7.0), 50.0, n, edge);
        }
        if past > 34.0 {
            let pop = ((past - 34.0) / 18.0).clamp(0.0, 1.0);
            mark(&p, pos2(x + 18.0, y + 19.0 - 6.0 * (1.0 - pop)), tone, n, edge * pop);
        }
    }
    // The gate: a pulse around it, the icon of the tool on it.
    for i in 0..2 {
        let t = (clock * 0.55 + i as f32 * 0.5).fract();
        p.circle_stroke(mid, 32.0 + 26.0 * t, Stroke::new(2.0, mix(a, b, t).gamma_multiply((1.0 - t) * 0.7)));
    }
    let g = Rect::from_center_size(mid, vec2(60.0, 60.0));
    p.rect_filled(g.expand(4.0), 19.0, colors::panel());
    gradient(&p, g, 16.0, a, b);
    p.text(g.center(), Align2::CENTER_CENTER, tone.icon(), FontId::proportional(32.0), Color32::WHITE);
}

/// Three points that light up one after the other.
fn points(p: &Painter, at: Pos2, tone: Tone, clock: f32) {
    let (a, b) = tone.pair();
    for i in 0..3 {
        let l = 0.5 + 0.5 * (clock * 4.0 - i as f32 * 0.9).sin();
        p.circle_filled(
            at + vec2(i as f32 * 11.0, 0.0),
            3.2,
            mix(a, b, i as f32 / 2.0).gamma_multiply(0.35 + 0.65 * l),
        );
    }
}

fn facts(j: &Job, t: &Track) -> [(&'static str, String); 4] {
    let now = Instant::now();
    let dash = || "…".to_string();
    let done = match (j.total > 0, j.unit.is_empty()) {
        (true, _) => format!("{} of {}", j.amount(j.done), j.amount(j.total)),
        (false, _) if j.done > 0 => j.amount(j.done),
        _ => dash(),
    };
    let speed = t.rate(now).map_or_else(dash, |r| match (j.unit.is_empty(), r) {
        (true, r) => format!("{}/s", crate::shell::bytes(r as u64)),
        (false, r) if r < 1.0 => format!("{:.0} a minute", r * 60.0),
        (false, r) if r < 10.0 => format!("{r:.1} a second"),
        (false, r) => format!("{} a second", count(r as u64)),
    });
    [
        (if j.unit.is_empty() { "Done" } else { "" }, done),
        ("Speed", speed),
        ("Time left", t.left(now).map_or_else(dash, |s| format!("about {}", time(s)))),
        ("Running for", time(now.duration_since(t.start).as_secs_f32())),
    ]
}

/// The large display. True: Stop was clicked (only drawn if `stop`).
pub fn panel(ui: &mut Ui, id: &str, j: &Job, stop: bool) -> bool {
    let t = track(ui, id, j);
    let clock = t.seen.duration_since(t.start).as_secs_f32() % 3600.0;
    let mut stopped = false;
    let (a, b) = j.tone.pair();
    egui::Frame::new()
        .fill(colors::panel())
        .stroke(Stroke::new(1.5, mix(a, b, 0.5).gamma_multiply(0.8)))
        .corner_radius(14.0)
        .inner_margin(18.0)
        .show(ui, |ui| {
            let w = ui.available_width();
            ui.set_width(w);
            // Title and percent.
            let (r, _) = ui.allocate_exact_size(vec2(w, 54.0), Sense::hover());
            let p = ui.painter().clone();
            let big = j.part().map(|_| format!("{:.0}%", (t.shown * 100.0).floor()));
            if let Some(s) = &big {
                p.text(r.right_center(), Align2::RIGHT_CENTER, s, bold(42.0), colors::text());
            } else {
                points(&p, r.right_center() - vec2(30.0, 0.0), j.tone, clock);
            }
            let room = r.width() - 130.0;
            let title = p.layout(j.title.into(), bold(22.0), colors::text(), room);
            let y = r.top() + title.size().y + 3.0;
            p.galley(r.min, title, colors::text());
            let mut note =
                egui::text::LayoutJob::simple(j.note.into(), FontId::proportional(14.5), colors::muted(), room);
            note.wrap.max_rows = 1;
            let g = ui.ctx().fonts_mut(|f| f.layout_job(note));
            p.galley(pos2(r.left(), y), g, colors::muted());
            ui.add_space(12.0);
            let (r, _) = ui.allocate_exact_size(vec2(w, 96.0), Sense::hover());
            scene(&p, r, j.tone, clock);
            ui.add_space(14.0);
            let (r, _) = ui.allocate_exact_size(vec2(w, 14.0), Sense::hover());
            bar(&p, r, j.tone, j.part().map(|_| t.shown), clock);
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                let end = if stop { 100.0 } else { 0.0 };
                let (r, _) = ui.allocate_exact_size(vec2(w - end, 44.0), Sense::hover());
                let one = r.width() / 4.0;
                for (i, (name, value)) in facts(j, &t).into_iter().enumerate() {
                    let x = r.left() + one * i as f32;
                    let cap = match j.unit.chars().next().filter(|_| name.is_empty()) {
                        Some(c) => c.to_uppercase().chain(j.unit.chars().skip(1)).collect(),
                        None => name.to_string(),
                    };
                    p.text(pos2(x, r.top()), Align2::LEFT_TOP, cap, FontId::proportional(13.0), colors::muted());
                    let mut g = p.layout_no_wrap(value.clone(), bold(17.0), colors::text());
                    if g.size().x > one - 10.0 {
                        g = p.layout_no_wrap(value, bold(14.0), colors::text());
                    }
                    p.galley(pos2(x, r.top() + 19.0), g, colors::text());
                }
                if stop {
                    stopped = ui.add_sized([88.0, 36.0], egui::Button::new(format!("{}  Stop", icons::STOP))).clicked();
                }
            });
        });
    stopped
}

/// The small display: the bar and one line below it.
pub fn strip(ui: &mut Ui, id: &str, j: &Job) {
    let t = track(ui, id, j);
    let clock = t.seen.duration_since(t.start).as_secs_f32() % 3600.0;
    let w = ui.available_width();
    let (r, _) = ui.allocate_exact_size(vec2(w, 12.0), Sense::hover());
    bar(ui.painter(), r, j.tone, j.part().map(|_| t.shown), clock);
    let [done, speed, left, _] = facts(j, &t);
    let mut s = j.note.to_string();
    let mut say = |x: String| {
        if !s.is_empty() {
            s.push_str("  ·  ");
        }
        s.push_str(&x);
    };
    if j.total > 0 {
        say(if j.unit.is_empty() { done.1 } else { format!("{} {}", done.1, j.unit) });
        say(format!("{:.0}%", (t.shown * 100.0).floor()));
    }
    for x in [speed.1, left.1.replace("about ", "")].into_iter().zip([" ", " left"]).filter(|x| x.0 != "…") {
        say(format!("{}{}", x.0, x.1).trim_end().to_string());
    }
    ui.label(egui::RichText::new(s).color(colors::muted()).size(13.5));
}

/// A short wait without numbers: moving points and a few words.
pub fn wait(ui: &mut Ui, tone: Tone, text: &str) {
    ui.ctx().request_repaint_after(Duration::from_millis(33));
    let clock = (ui.input(|i| i.time) % 3600.0) as f32;
    let (r, _) = ui.allocate_exact_size(vec2(32.0, 20.0), Sense::hover());
    points(ui.painter(), pos2(r.left() + 4.0, r.center().y), tone, clock);
    if !text.is_empty() {
        ui.label(egui::RichText::new(text).color(colors::muted()));
    }
}

/// A part of a ring from the top, clockwise: how far a tool is, on its tile.
pub fn ring(p: &Painter, c: Pos2, radius: f32, tone: Tone, part: f32) {
    let (a, b) = tone.pair();
    p.circle_stroke(c, radius, Stroke::new(4.0, colors::bg()));
    let n = (48.0 * part.clamp(0.0, 1.0)).ceil().max(1.0) as usize;
    let at = |i: usize| {
        let w = part.clamp(0.0, 1.0) * TAU * i as f32 / n as f32 - PI / 2.0;
        c + vec2(w.cos(), w.sin()) * radius
    };
    for i in 0..n {
        p.line_segment(
            [at(i), at(i + 1)],
            Stroke::new(4.0, mix(mix(a, Color32::WHITE, 0.35), mix(b, Color32::WHITE, 0.35), i as f32 / n as f32)),
        );
    }
}

/// A line around a box in the colour of the tool.
pub fn edge(p: &Painter, r: Rect, round: f32, tone: Tone, strength: f32) {
    let (a, b) = tone.pair();
    p.rect_stroke(r, round, Stroke::new(1.5, mix(colors::cell_hover(), mix(a, b, 0.4), strength)), StrokeKind::Inside);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words() {
        assert_eq!((time(3.2), time(250.0), time(7500.0)), ("3 s".into(), "4 min 10 s".into(), "2 h 5 min".into()));
        assert_eq!((count(7), count(1000), count(1234567)), ("7".into(), "1,000".into(), "1,234,567".into()));
    }

    #[test]
    fn speed_and_time_left() {
        let t0 = Instant::now();
        let at = |s: f32| t0 + Duration::from_secs_f32(s);
        let mut t = Track::new(t0, 0, 0);
        assert!(t.rate(at(0.1)).is_none() && t.left(at(5.0)).is_none());
        // The total becomes known: still the same work. Ten a second.
        for i in 0..=100 {
            t.update(at(i as f32 * 0.1), i, 1000, false);
        }
        assert!(t.start == t0 && (t.rate(at(10.0)).unwrap() - 10.0).abs() < 0.5);
        assert!((t.left(at(10.0)).unwrap() - 90.0).abs() < 5.0);
        // Slower now: the old speed is forgotten after ten seconds.
        for i in 0..=150 {
            t.update(at(10.0 + i as f32 * 0.1), 100 + i / 10, 1000, false);
        }
        assert!((t.rate(at(25.0)).unwrap() - 1.0).abs() < 0.3);
        // Another screen for a minute: the same work. Starting over, or another total: new.
        t.update(at(90.0), 300, 1000, false);
        assert_eq!(t.start, t0);
        t.update(at(91.0), 0, 1000, false);
        assert_eq!(t.start, at(91.0));
        t.update(at(92.0), 5, 70, false);
        assert_eq!(t.start, at(92.0));
        t.update(at(93.0), 70, 70, false);
        assert!(t.left(at(95.0)).is_none(), "finished");
        // Nothing counted yet, another screen for a while: the clock goes on if the tool is known to be at work.
        let mut t = Track::new(t0, 0, 0);
        t.update(at(30.0), 0, 0, true);
        assert_eq!(t.start, t0);
        t.update(at(60.0), 0, 0, false);
        assert_eq!(t.start, at(60.0));
    }
}
