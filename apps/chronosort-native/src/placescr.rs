//! Add a place, like the Tauri app's Places screen: choose a folder → see its photos and videos (the ones that
//! already have a place are not ticked) → search the built-in place list (a town, an area or a country; no
//! internet) with a small map → write the place into the ticked files (a verified copy of each is kept first)
//! → Undo, also for earlier runs in that folder. Logic: `cs_app::places` (ExifTool).

use crate::shell::{self, card, page, primary};
use crate::sortflow::plural;
use crate::{App, bold, colors, icons};
use cs_app::places::{Folder, Found, Report, Target, UndoReport};
use egui::{Align2, Color32, FontId, Key, RichText, Sense, Stroke, StrokeKind, vec2};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

#[derive(PartialEq, Clone, Copy)]
enum Phase {
    Pick,
    Choose,
    Done,
}

enum Msg {
    Scanned(Box<Result<Folder, String>>),
    Found(String, Box<Result<Found, String>>),
    Progress(usize, usize),
    Applied(Box<Result<Report, String>>),
    Undone(Box<Result<UndoReport, String>>),
}

enum Ask {
    Apply,
    Undo(String),
}

pub struct PlacesScr {
    phase: Phase,
    folder: String,
    looking: bool,
    scan: Option<Arc<Folder>>,
    chosen: HashSet<String>,
    query: String,
    asked: String,
    typed_at: Option<Instant>,
    searching: bool,
    found: Option<Found>,
    target: Option<Target>,
    working: Option<(usize, usize)>,
    cancel: Arc<AtomicBool>,
    report: Option<Report>,
    undone: Option<UndoReport>,
    undoing: bool,
    ask: Option<Ask>,
    error: Option<String>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
}

impl Default for PlacesScr {
    fn default() -> Self {
        let (tx, rx) = channel();
        Self {
            phase: Phase::Pick,
            folder: String::new(),
            looking: false,
            scan: None,
            chosen: HashSet::new(),
            query: String::new(),
            asked: String::new(),
            typed_at: None,
            searching: false,
            found: None,
            target: None,
            working: None,
            cancel: Arc::new(AtomicBool::new(false)),
            report: None,
            undone: None,
            undoing: false,
            ask: None,
            error: None,
            tx,
            rx,
        }
    }
}

fn label_of(t: &Target) -> String {
    match t {
        Target::City { place } => place.label(),
        Target::Region { name, country, .. } => format!("{name}, {country} (general area)"),
        Target::Country { name, .. } => format!("{name} (country only)"),
    }
}

fn what_is_written(t: &Target) -> &'static str {
    match t {
        Target::City { .. } => "The town's map position and its name are written into each photo.",
        Target::Region { .. } => {
            "Only the area and country names are written; no map position. An old map position or town name is removed."
        }
        Target::Country { .. } => {
            "Only the country name is written; no map position. An old map position, town or area name is removed."
        }
    }
}

impl PlacesScr {
    pub fn busy(&self) -> bool {
        self.looking || self.working.is_some() || self.undoing
    }
    pub fn popup(&self) -> bool {
        self.ask.is_some()
    }
    pub fn in_progress(&self) -> bool {
        self.phase != Phase::Pick
    }
    pub fn state_text(&self) -> Vec<String> {
        let mut v = vec![format!(
            "places.phase={} places.error={:?} places.chosen={} places.target={:?} places.found={}",
            match self.phase {
                Phase::Pick => "pick",
                Phase::Choose => "choose",
                Phase::Done => "done",
            },
            self.error,
            self.chosen.len(),
            self.target.as_ref().map(label_of),
            self.found.as_ref().map_or(0, |f| f.places.len() + f.regions.len() + f.countries.len())
        )];
        if let Some(s) = &self.scan {
            v.push(format!(
                "places.files={} places.with_place={} places.runs={}",
                s.files.len(),
                s.files.iter().filter(|f| f.has_place).count(),
                s.runs.len()
            ));
        }
        if let Some(r) = &self.report {
            v.push(format!("places.changed={} places.failed={}", r.changed, r.failed.len()));
        }
        if let Some(u) = &self.undone {
            v.push(format!("places.restored={}", u.restored));
        }
        v
    }

    fn look(&mut self, ctx: &egui::Context) {
        self.error = None;
        self.looking = true;
        let (tx, ctx, root) = (self.tx.clone(), ctx.clone(), PathBuf::from(self.folder.trim()));
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Scanned(Box::new(cs_app::places::scan(&root))));
            ctx.request_repaint();
        });
    }

    fn poll(&mut self, ctx: &egui::Context) {
        let msgs: Vec<Msg> = self.rx.try_iter().collect();
        for m in msgs {
            match m {
                Msg::Scanned(r) => {
                    self.looking = false;
                    match *r {
                        Ok(f) => {
                            // Photos that already have a place are not ticked (never overwritten by accident).
                            self.chosen = f.files.iter().filter(|x| !x.has_place).map(|x| x.rel.clone()).collect();
                            self.scan = Some(Arc::new(f));
                            self.phase = Phase::Choose;
                        }
                        Err(e) => self.error = Some(e),
                    }
                }
                Msg::Found(q, r) => {
                    if q == self.query.trim() {
                        self.searching = false;
                        match *r {
                            Ok(f) => self.found = Some(f),
                            Err(e) => self.error = Some(e),
                        }
                    }
                }
                Msg::Progress(d, t) => self.working = Some((d, t)),
                Msg::Applied(r) => {
                    self.working = None;
                    match *r {
                        Ok(rep) => {
                            self.report = Some(rep);
                            self.undone = None;
                            self.phase = Phase::Done;
                        }
                        Err(e) => self.error = Some(e),
                    }
                }
                Msg::Undone(r) => {
                    self.undoing = false;
                    match *r {
                        Ok(u) => {
                            self.undone = Some(u);
                            // Look again so the pins, ticks and the earlier runs match the files now.
                            if self.phase == Phase::Choose {
                                self.look(ctx);
                            }
                        }
                        Err(e) => self.error = Some(e),
                    }
                }
            }
        }
        // Search a moment after the last key (the first search loads the list: a few seconds).
        let q = self.query.trim().to_string();
        if let Some(t) = self.typed_at {
            if t.elapsed() >= Duration::from_millis(250) {
                self.typed_at = None;
                if q.chars().count() < 2 {
                    self.found = None;
                } else if q != self.asked {
                    self.asked = q.clone();
                    self.searching = true;
                    let (tx, ctx) = (self.tx.clone(), ctx.clone());
                    std::thread::spawn(move || {
                        let r = cs_app::places::search(&q);
                        let _ = tx.send(Msg::Found(q, Box::new(r)));
                        ctx.request_repaint();
                    });
                }
            } else {
                ctx.request_repaint_after(Duration::from_millis(260));
            }
        }
    }

    fn apply(&mut self, ctx: &egui::Context) {
        let (Some(s), Some(t)) = (self.scan.clone(), self.target.clone()) else { return };
        let rels: Vec<String> =
            s.files.iter().filter(|f| self.chosen.contains(&f.rel)).map(|f| f.rel.clone()).collect();
        self.error = None;
        self.working = Some((0, rels.len()));
        self.cancel.store(false, Ordering::Relaxed);
        let (tx, ctx, cancel) = (self.tx.clone(), ctx.clone(), self.cancel.clone());
        std::thread::spawn(move || {
            let (tx2, c2) = (tx.clone(), ctx.clone());
            let progress = move |d: usize, t: usize| {
                let _ = tx2.send(Msg::Progress(d, t));
                c2.request_repaint();
            };
            let r = cs_app::places::apply(&s.folder, &rels, &t, &progress, &cancel);
            let _ = tx.send(Msg::Applied(Box::new(r)));
            ctx.request_repaint();
        });
    }

    fn undo(&mut self, run: String, ctx: &egui::Context) {
        let Some(s) = self.scan.clone() else { return };
        self.error = None;
        self.undoing = true;
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Undone(Box::new(cs_app::places::undo(&s.folder, &run))));
            ctx.request_repaint();
        });
    }

    /// Look at this folder right away (right-click a folder → Add a place).
    pub fn start_with(&mut self, folder: PathBuf, ctx: &egui::Context) {
        *self = Self::default();
        self.folder = folder.display().to_string();
        self.look(ctx);
    }

    fn reset(&mut self) {
        let f = std::mem::take(&mut self.folder);
        *self = Self::default();
        self.folder = f;
    }
}

fn problem(ui: &mut egui::Ui, text: &str) {
    egui::Frame::new().fill(colors::RED.gamma_multiply(0.2)).corner_radius(6.0).inner_margin(10.0).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(text).color(Color32::from_rgb(0xff, 0x9a, 0x9a)));
    });
}

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    let ctx = ui.ctx().clone();
    let mut s = std::mem::take(&mut app.placescr);
    s.poll(&ctx);
    // The footer of the Choose step stays at the bottom of the window.
    if s.phase == Phase::Choose {
        egui::Panel::bottom("places-foot").frame(egui::Frame::new().fill(colors::PANEL).inner_margin(12.0)).show(
            ui,
            |ui| {
                foot(&mut s, ui, &ctx);
            },
        );
    }
    page(ui, "places", 1240.0, |ui| {
        ui.label(RichText::new("Add a place to photos").font(bold(26.0)));
        ui.label(
            RichText::new(
                "Write where photos were taken, for example the town of a holiday, into many photos at once. Photo apps \
                 can then show them on a map or find them by place. The list of places is built in, so no internet is \
                 needed.",
            )
            .color(colors::MUTED),
        );
        ui.add_space(10.0);
        if let Some(e) = &s.error {
            problem(ui, e);
            ui.add_space(6.0);
        }
        match s.phase {
            Phase::Pick => pick(&mut s, ui, &ctx),
            Phase::Choose => choose(&mut s, app, ui, &ctx),
            Phase::Done => done(&mut s, ui, &ctx),
        }
    });
    questions(&mut s, ui, &ctx);
    app.placescr = s;
}

fn pick(s: &mut PlacesScr, ui: &mut egui::Ui, ctx: &egui::Context) {
    card(ui, |ui| {
        ui.label(RichText::new("Folder with the photos").font(bold(15.0)));
        ui.add_enabled_ui(!s.looking, |ui| {
            shell::folder_row(ui, "places-folder", &mut s.folder, "Folder with the photos that need a place");
        });
        ui.label(
            RichText::new(
                "Tip: use this on your sorted copies (for example Sorted\\2005), not on your only originals. A copy of \
                 every photo is kept before it is changed, so it can be undone.",
            )
            .color(colors::MUTED)
            .small(),
        );
        ui.separator();
        ui.horizontal(|ui| {
            if s.looking {
                ui.spinner();
                ui.label(RichText::new("Looking at the photos …").color(colors::MUTED));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if primary(ui, !s.folder.trim().is_empty() && !s.looking, "Look at the photos") {
                    s.look(ctx);
                }
            });
        });
    });
}

fn undone_note(s: &PlacesScr, ui: &mut egui::Ui) {
    let Some(u) = &s.undone else { return };
    let mut t = format!("{}  Undone: {} put back.", icons::CHECK, plural(u.restored, "photo", "photos"));
    if !u.kept.is_empty() {
        t += &format!(" {} changed again since and left alone.", plural(u.kept.len(), "was", "were"));
    }
    ui.label(RichText::new(t).color(colors::GREEN).strong());
    if !u.failed.is_empty() {
        card(ui, |ui| {
            ui.label(RichText::new(format!("Could not be put back ({})", u.failed.len())).font(bold(16.0)));
            ui.label(
                RichText::new("The copies are still kept in .chronosort\\place-backups, so you can try Undo again.")
                    .color(colors::MUTED)
                    .small(),
            );
            for (p, why) in &u.failed {
                ui.label(RichText::new(format!("{p} — {why}")).monospace().small());
            }
        });
    }
}

fn choose(s: &mut PlacesScr, app: &mut App, ui: &mut egui::Ui, ctx: &egui::Context) {
    let Some(f) = s.scan.clone() else { return };
    let with_place = f.files.iter().filter(|x| x.has_place).count();
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(RichText::new(plural(f.files.len(), "photo or video", "photos and videos")).font(bold(22.0)));
            let mut t = String::new();
            if with_place > 0 {
                t += &format!("{} a place (not ticked). ", plural(with_place, "already has", "already have"));
            }
            t += &format!("{} ticked.", plural(s.chosen.len(), "is", "are"));
            ui.label(RichText::new(t).color(colors::MUTED));
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
            if ui.add_enabled(!s.busy(), egui::Button::new(format!("{}  Another folder", icons::BACK))).clicked() {
                s.reset();
            }
        });
    });
    undone_note(s, ui);
    if !f.runs.is_empty() {
        card(ui, |ui| {
            ui.label(RichText::new("Earlier in this folder").strong());
            for r in &f.runs {
                ui.horizontal(|ui| {
                    ui.label(format!("“{}” added to {}", r.place, plural(r.changed.len(), "photo", "photos")));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add_enabled(!s.busy(), egui::Button::new("Undo").small()).clicked() {
                            s.ask = Some(Ask::Undo(r.run.clone()));
                        }
                    });
                });
            }
        });
    }
    ui.add_space(8.0);
    card(ui, |ui| {
        ui.label(RichText::new("Which place?").font(bold(15.0)));
        let r = ui.add_enabled(
            !s.busy(),
            egui::TextEdit::singleline(&mut s.query)
                .hint_text("Type a town, area or country, e.g. Adelaide, Tuscany, Italy")
                .font(FontId::proportional(17.0))
                .desired_width(f32::INFINITY),
        );
        if r.changed() {
            s.typed_at = Some(Instant::now());
        }
        if s.searching && s.found.is_none() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new("Loading the list of places (first time only) …").color(colors::MUTED).small());
            });
        }
        if let Some(found) = s.found.clone() {
            choices(s, ui, &found);
        }
        if let Some(t) = &s.target {
            let (lat, lon, mark) = match t {
                Target::City { place } => (place.lat, place.lon, crate::worldmap::Mark::Town),
                Target::Region { .. } | Target::Country { .. } => {
                    // The rough middle comes with the search result, not with the target.
                    let hit = s.found.as_ref().and_then(|f| match t {
                        Target::Region { name, code, .. } => {
                            f.regions.iter().find(|r| &r.name == name && &r.code == code).map(|r| (r.lat, r.lon))
                        }
                        Target::Country { code, .. } => {
                            f.countries.iter().find(|c| &c.code == code).map(|c| (c.lat, c.lon))
                        }
                        _ => None,
                    });
                    let (la, lo) = hit.unwrap_or((f64::NAN, f64::NAN));
                    let m = if matches!(t, Target::Region { .. }) {
                        crate::worldmap::Mark::Area
                    } else {
                        crate::worldmap::Mark::Country
                    };
                    (la, lo, m)
                }
            };
            if lat.is_finite() {
                ui.add_space(6.0);
                crate::worldmap::show(ui, lat, lon, mark, &label_of(t));
            }
        }
    });
    ui.add_space(8.0);
    // The files, by folder.
    let mut groups: Vec<(String, Vec<&cs_app::places::FoundFile>)> = Vec::new();
    for x in &f.files {
        let d = x.rel.rsplit_once('/').map_or("(top folder)", |(d, _)| d);
        match groups.iter_mut().find(|g| g.0 == d) {
            Some(g) => g.1.push(x),
            None => groups.push((d.to_string(), vec![x])),
        }
    }
    for (dir, files) in &groups {
        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(dir).monospace().strong());
                ui.label(RichText::new(files.len().to_string()).color(colors::MUTED).small());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("Untick all").clicked() {
                        for x in files {
                            s.chosen.remove(&x.rel);
                        }
                    }
                    if ui.small_button("Tick all").clicked() {
                        for x in files {
                            s.chosen.insert(x.rel.clone());
                        }
                    }
                });
            });
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Min).with_main_wrap(true), |ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                for x in files {
                    let on = s.chosen.contains(&x.rel);
                    let (r, resp) = ui.allocate_exact_size(vec2(96.0, 96.0), Sense::click());
                    ui.painter().rect_filled(r, 8.0, colors::CELL);
                    let pic = shell::thumb(app, ui, &x.abs, cs_thumb::DEFAULT_SIZE, r.shrink(3.0), true);
                    if !pic {
                        let t = if x.kind == cs_model::MediaKind::Video {
                            icons::PLAY.to_string()
                        } else {
                            x.rel.rsplit('.').next().unwrap_or("").to_uppercase()
                        };
                        ui.painter().text(
                            r.center(),
                            Align2::CENTER_CENTER,
                            t,
                            FontId::proportional(13.0),
                            colors::MUTED,
                        );
                    }
                    if !on {
                        ui.painter().rect_filled(r, 8.0, Color32::from_black_alpha(130));
                    } else {
                        ui.painter().rect_stroke(r, 8.0, Stroke::new(3.0, colors::ACCENT), StrokeKind::Inside);
                    }
                    let b = egui::Rect::from_min_size(r.min + vec2(6.0, 6.0), vec2(18.0, 18.0));
                    ui.painter().rect_filled(b, 4.0, if on { colors::ACCENT } else { colors::CELL });
                    if on {
                        ui.painter().text(
                            b.center(),
                            Align2::CENTER_CENTER,
                            icons::CHECK,
                            FontId::proportional(13.0),
                            Color32::WHITE,
                        );
                    }
                    if x.has_place {
                        ui.painter().text(
                            r.right_bottom() - vec2(6.0, 4.0),
                            Align2::RIGHT_BOTTOM,
                            icons::PIN_FILLED,
                            FontId::proportional(16.0),
                            colors::RED,
                        );
                    }
                    let tip = if x.has_place { format!("{} (already has a place)", x.rel) } else { x.rel.clone() };
                    if resp.on_hover_text(tip).clicked() && !s.chosen.remove(&x.rel) {
                        s.chosen.insert(x.rel.clone());
                    }
                }
            });
        });
        ui.add_space(8.0);
    }
    let _ = ctx;
}

fn choices(s: &mut PlacesScr, ui: &mut egui::Ui, found: &Found) {
    let mut items: Vec<(Target, String, String)> = Vec::new();
    let regions: Vec<(Target, String, String)> = found
        .regions
        .iter()
        .map(|r| {
            (
                Target::Region { name: r.name.clone(), country: r.country.clone(), code: r.code.clone() },
                r.name.clone(),
                format!("{} · general area, no town (no map position)", r.country),
            )
        })
        .collect();
    if found.regions_first() {
        items.extend(regions.iter().cloned());
    }
    for p in &found.places {
        let mut sub: Vec<&str> = Vec::new();
        if !p.region.is_empty() {
            sub.push(&p.region);
        }
        sub.push(&p.country);
        let mut t = sub.join(", ");
        if p.population >= 1000 {
            t += &format!(" · {} thousand people", p.population / 1000);
        }
        items.push((Target::City { place: p.clone() }, p.city.clone(), t));
    }
    if !found.regions_first() {
        items.extend(regions);
    }
    for c in &found.countries {
        items.push((
            Target::Country { name: c.name.clone(), code: c.code.clone() },
            c.name.clone(),
            "country only (no map position)".into(),
        ));
    }
    if items.is_empty() {
        ui.label(RichText::new("No place found. Try another spelling or a bigger town nearby.").color(colors::MUTED));
        return;
    }
    let same = |a: &Target, b: &Target| match (a, b) {
        (Target::City { place: x }, Target::City { place: y }) => x.lat == y.lat && x.lon == y.lon,
        (Target::Region { name: n1, code: c1, .. }, Target::Region { name: n2, code: c2, .. }) => n1 == n2 && c1 == c2,
        (Target::Country { code: c1, .. }, Target::Country { code: c2, .. }) => c1 == c2,
        _ => false,
    };
    ui.add_space(6.0);
    let w = ((ui.available_width() - 12.0) / 3.0).max(240.0);
    ui.with_layout(egui::Layout::left_to_right(egui::Align::Min).with_main_wrap(true), |ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        for (t, title, sub) in items {
            let on = s.target.as_ref().is_some_and(|x| same(x, &t));
            let mut job = egui::text::LayoutJob::default();
            job.append(&format!("{title}\n"), 0.0, egui::TextFormat::simple(bold(15.0), colors::TEXT));
            job.append(&sub, 0.0, egui::TextFormat::simple(FontId::proportional(12.5), colors::MUTED));
            job.wrap.max_width = w - 24.0;
            let b = egui::Button::new(job)
                .min_size(vec2(w, 52.0))
                .fill(if on { colors::ACCENT.gamma_multiply(0.22) } else { colors::CELL })
                .stroke(Stroke::new(1.0, if on { colors::ACCENT } else { colors::CELL_HOVER }));
            if ui.add_sized([w, 52.0], b).clicked() {
                s.target = Some(t);
            }
        }
    });
}

fn foot(s: &mut PlacesScr, ui: &mut egui::Ui, ctx: &egui::Context) {
    ui.horizontal(|ui| {
        if let Some((d, t)) = s.working {
            ui.vertical(|ui| {
                ui.set_width(460.0);
                let f = if t > 0 { d as f32 / t as f32 } else { 0.0 };
                ui.add(egui::ProgressBar::new(f).desired_height(10.0));
                ui.label(RichText::new(format!("Adding the place: {d} of {t} …")).color(colors::MUTED).small());
            });
            if ui.button(format!("{}  Stop", icons::STOP)).clicked() {
                s.cancel.store(true, Ordering::Relaxed);
            }
            return;
        }
        let t = s.target.as_ref().map_or("Choose a place above.".to_string(), |t| format!("Place: {}", label_of(t)));
        ui.label(RichText::new(t).color(colors::MUTED));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let n = s.chosen.len();
            if primary(
                ui,
                s.target.is_some() && n > 0 && !s.busy(),
                &format!("Add the place to {}", plural(n, "photo", "photos")),
            ) {
                s.ask = Some(Ask::Apply);
            }
        });
    });
    let _ = ctx;
}

fn done(s: &mut PlacesScr, ui: &mut egui::Ui, ctx: &egui::Context) {
    let (Some(r), Some(t)) = (s.report.as_ref(), s.target.as_ref()) else { return };
    let (changed, failed, run, label) = (r.changed, r.failed.clone(), r.run.clone(), label_of(t));
    card(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new(icons::CHECK_CIRCLE).size(44.0).color(colors::GREEN));
            ui.vertical(|ui| {
                ui.label(
                    RichText::new(format!("“{label}” was added to {}", plural(changed, "photo", "photos")))
                        .font(bold(22.0)),
                );
                ui.label(
                    RichText::new(
                        "A copy of each photo was kept first, in .chronosort\\place-backups inside the folder.",
                    )
                    .color(colors::MUTED),
                );
            });
        });
    });
    if !failed.is_empty() {
        card(ui, |ui| {
            ui.label(RichText::new(format!("Not changed ({})", failed.len())).font(bold(16.0)));
            for (p, why) in &failed {
                ui.label(RichText::new(format!("{p} — {why}")).monospace().small());
            }
        });
    }
    undone_note(s, ui);
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        let can_undo = changed > 0 && s.undone.as_ref().is_none_or(|u| !u.failed.is_empty());
        if can_undo {
            let b = egui::Button::new(RichText::new("Undo").color(Color32::WHITE)).fill(colors::RED);
            if ui.add_enabled(!s.busy(), b).clicked() {
                s.ask = Some(Ask::Undo(run.clone()));
            }
        }
        if s.undoing {
            ui.spinner();
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if primary(ui, !s.busy(), "Add another place") {
                s.phase = Phase::Choose;
                s.report = None;
                s.undone = None;
                s.look(ctx);
            }
            if ui.button("Open the folder").clicked()
                && let Some(f) = &s.scan
                && let Err(e) = cs_platform::open_in_file_manager(&f.folder)
            {
                s.error = Some(e.to_string());
            }
        });
    });
}

fn questions(s: &mut PlacesScr, ui: &mut egui::Ui, ctx: &egui::Context) {
    let Some(a) = &s.ask else { return };
    let (title, text, button) = match a {
        Ask::Apply => {
            let Some(t) = &s.target else {
                s.ask = None;
                return;
            };
            let n = s.chosen.len();
            let replacing = s
                .scan
                .as_ref()
                .map_or(0, |f| f.files.iter().filter(|x| x.has_place && s.chosen.contains(&x.rel)).count());
            let mut text = what_is_written(t).to_string();
            if replacing > 0 {
                text += &format!(
                    "\n{} a place; it will be replaced.",
                    plural(replacing, "photo already has", "photos already have")
                );
            }
            text += "\n\nThis changes these files. A copy of each photo is kept first, so you can undo it.";
            (format!("Add “{}” to {}?", label_of(t), plural(n, "photo", "photos")), text, "Add the place")
        }
        Ask::Undo(_) => (
            "Undo?".to_string(),
            "Put these photos back the way they were before the place was added?".to_string(),
            "Undo",
        ),
    };
    let mut yes = false;
    let mut no = false;
    egui::Modal::new(egui::Id::unique("places-ask")).show(ui.ctx(), |ui| {
        ui.set_width(480.0);
        ui.label(RichText::new(&title).font(bold(18.0)));
        ui.add_space(6.0);
        ui.label(&text);
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            let b =
                egui::Button::new(RichText::new(format!("  {button}  ")).color(Color32::WHITE)).fill(colors::ACCENT);
            yes = ui.add(b).clicked();
            no = ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(Key::Escape));
        });
    });
    if yes {
        match s.ask.take() {
            Some(Ask::Apply) => s.apply(ctx),
            Some(Ask::Undo(run)) => s.undo(run, ctx),
            None => {}
        }
    } else if no {
        s.ask = None;
    }
}
