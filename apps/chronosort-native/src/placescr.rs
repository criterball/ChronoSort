//! Add a place, like the Tauri app's Places screen: choose a folder → see its photos and videos (the ones that
//! already have a place are not ticked) → search the built-in place list (a town, an area or a country; no
//! internet) or click a town on the offline map → write the place into the ticked files (a verified copy of each is kept first)
//! → Undo, also for earlier runs in that folder. Logic: `cs_app::places` (ExifTool).

use crate::mapview::{MapView, Mark};
use crate::shell::{self, card, page, primary};
use crate::sortflow::plural;
use crate::{App, bold, colors, icons};
use cs_app::places::{Folder, Found, Plan, Report, Target, UndoReport};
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
    Planned(Result<Plan, String>),
    Found(String, Box<Result<Found, String>>),
    Progress(usize, usize),
    Applied(Box<Result<Report, String>>),
    Undone(Box<Result<UndoReport, String>>),
}

enum Ask {
    Apply,
    Names,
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
    map: MapView,
    /// The rough middle of a chosen area or country (it is not part of the target).
    middle: Option<(f64, f64)>,
    map_note: Option<String>,
    /// Names for the photos that only have a map position.
    plan: Option<Plan>,
    planning: bool,
    /// The last run wrote names from positions, not one chosen place.
    wrote_names: bool,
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
            map: MapView::default(),
            middle: None,
            map_note: None,
            plan: None,
            planning: false,
            wrote_names: false,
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
        Target::Names { names } => names.label(),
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
        Target::Names { .. } => "Only the names are written; the map position stays as it is.",
    }
}

impl PlacesScr {
    /// At work now, and how far (if that is known).
    pub fn work(&self) -> Option<Option<f32>> {
        self.busy().then(|| self.working.and_then(|(d, t)| (t > 0).then(|| d as f32 / t as f32)))
    }
    pub fn busy(&self) -> bool {
        self.looking || self.planning || self.working.is_some() || self.undoing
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
        v.push(self.map.state_text());
        if let Some(p) = &self.plan {
            v.push(format!(
                "places.plan={} places.plan_unknown={} places.plan_first={:?}",
                p.photos(),
                p.unknown.len(),
                p.groups.first().map(|g| g.0.label())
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
                            let f = Arc::new(f);
                            self.scan = Some(f.clone());
                            self.phase = Phase::Choose;
                            self.plan = None;
                            if f.files.iter().any(|x| x.gps.is_some() && !x.named) {
                                self.planning = true;
                                let (tx, ctx) = (self.tx.clone(), ctx.clone());
                                std::thread::spawn(move || {
                                    let _ = tx.send(Msg::Planned(cs_app::places::plan_names(&f)));
                                    ctx.request_repaint();
                                });
                            }
                        }
                        Err(e) => self.error = Some(e),
                    }
                }
                Msg::Planned(r) => {
                    self.planning = false;
                    match r {
                        Ok(p) => self.plan = Some(p),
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

    /// Write the chosen place into the ticked files.
    fn apply(&mut self, ctx: &egui::Context) {
        let (Some(s), Some(t)) = (self.scan.clone(), self.target.clone()) else { return };
        let rels: Vec<String> =
            s.files.iter().filter(|f| self.chosen.contains(&f.rel)).map(|f| f.rel.clone()).collect();
        self.wrote_names = false;
        self.write(ctx, rels.len(), move |progress, cancel| {
            cs_app::places::apply(&s.folder, &rels, &t, progress, cancel)
        });
    }

    /// Write the names that belong to the map positions.
    fn apply_names(&mut self, ctx: &egui::Context) {
        let (Some(s), Some(p)) = (self.scan.clone(), self.plan.clone()) else { return };
        self.wrote_names = true;
        self.write(ctx, p.photos(), move |progress, cancel| {
            cs_app::places::write_names(&s.folder, &p, progress, cancel)
        });
    }

    fn write(
        &mut self,
        ctx: &egui::Context,
        total: usize,
        job: impl FnOnce(&(dyn Fn(usize, usize) + Sync), &AtomicBool) -> Result<Report, String> + Send + 'static,
    ) {
        self.error = None;
        self.working = Some((0, total));
        self.cancel.store(false, Ordering::Relaxed);
        let (tx, ctx, cancel) = (self.tx.clone(), ctx.clone(), self.cancel.clone());
        std::thread::spawn(move || {
            let (tx2, c2) = (tx.clone(), ctx.clone());
            let progress = move |d: usize, t: usize| {
                let _ = tx2.send(Msg::Progress(d, t));
                c2.request_repaint();
            };
            let _ = tx.send(Msg::Applied(Box::new(job(&progress, &cancel))));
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
        ui.label(RichText::new(text).color(colors::red_text()));
    });
}

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    let ctx = ui.ctx().clone();
    let mut s = std::mem::take(&mut app.placescr);
    s.poll(&ctx);
    // The footer of the Choose step stays at the bottom of the window.
    if s.phase == Phase::Choose {
        egui::Panel::bottom("places-foot").frame(egui::Frame::new().fill(colors::panel()).inner_margin(12.0)).show(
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
            .color(colors::muted()),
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
            .color(colors::muted())
            .small(),
        );
        ui.separator();
        ui.horizontal(|ui| {
            if s.looking {
                crate::work::wait(ui, crate::work::Tone::Places, "Looking at the photos …");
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
    ui.label(RichText::new(t).color(colors::green()).strong());
    if !u.failed.is_empty() {
        card(ui, |ui| {
            ui.label(RichText::new(format!("Could not be put back ({})", u.failed.len())).font(bold(16.0)));
            ui.label(
                RichText::new("The copies are still kept in .chronosort\\place-backups, so you can try Undo again.")
                    .color(colors::muted())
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
            ui.label(RichText::new(t).color(colors::muted()));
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
    names_card(s, ui);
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
                crate::work::wait(ui, crate::work::Tone::Places, "Loading the list of places (first time only) …");
            });
        }
        if let Some(found) = s.found.clone() {
            choices(s, ui, &found);
        }
        ui.add_space(6.0);
        map(s, ui, &f);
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
                ui.label(RichText::new(files.len().to_string()).color(colors::muted()).small());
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
                    ui.painter().rect_filled(r, 8.0, colors::cell());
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
                            colors::muted(),
                        );
                    }
                    if !on {
                        ui.painter().rect_filled(r, 8.0, Color32::from_black_alpha(130));
                    } else {
                        ui.painter().rect_stroke(r, 8.0, Stroke::new(3.0, colors::accent()), StrokeKind::Inside);
                    }
                    let b = egui::Rect::from_min_size(r.min + vec2(6.0, 6.0), vec2(18.0, 18.0));
                    ui.painter().rect_filled(b, 4.0, if on { colors::accent() } else { colors::cell() });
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
                            colors::red_text(),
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

/// The map: the photos that have a position, the chosen place, and a click to choose a town.
fn map(s: &mut PlacesScr, ui: &mut egui::Ui, f: &Folder) {
    let mark = match &s.target {
        Some(Target::City { place }) => Some((place.lat, place.lon, Mark::Town)),
        Some(t) => {
            let m = if matches!(t, Target::Region { .. }) { Mark::Area } else { Mark::Country };
            s.middle.map(|(la, lo)| (la, lo, m))
        }
        None => None,
    };
    let dots: Vec<(f64, f64)> = f.files.iter().filter_map(|x| x.gps).collect();
    let size = vec2(ui.available_width(), 380.0);
    if let Some((lat, lon)) = s.map.show(ui, size, mark, &dots)
        && !s.busy()
    {
        match s.map.town_at(lat, lon) {
            Some(place) => {
                s.map_note = None;
                s.map.keep_view(place.lat, place.lon);
                s.target = Some(Target::City { place });
            }
            None => s.map_note = Some("No town there. Zoom in and click nearer to a town.".into()),
        }
    }
    let note = match (&s.map_note, mark) {
        (Some(n), _) => n.clone(),
        (None, Some((_, _, m))) if m != Mark::Town => "Rough middle shown; no map position is written.".into(),
        _ if s.map.wants_streets() => {
            "This is as close as the built-in map goes. Streets for a region can be added in Settings.".into()
        }
        _ if dots.is_empty() => "Drag to move, + and − to zoom. Click a town to choose it.".into(),
        _ => "Drag to move, + and − to zoom. Click a town to choose it. Yellow dots are photos with a position.".into(),
    };
    ui.label(RichText::new(note).color(colors::muted()).small());
}

/// Photos that know where they were taken, but not what the place is called.
fn names_card(s: &mut PlacesScr, ui: &mut egui::Ui) {
    if s.planning {
        ui.add_space(8.0);
        card(ui, |ui| {
            crate::work::wait(ui, crate::work::Tone::Places, "Looking up the names of the map positions …");
        });
        return;
    }
    let Some(p) = s.plan.clone().filter(|p| p.photos() + p.unknown.len() > 0) else { return };
    ui.add_space(8.0);
    card(ui, |ui| {
        ui.horizontal(|ui| {
            let t = plural(
                p.photos(),
                "photo has a map position but no place name",
                "photos have a map position but no place name",
            );
            ui.label(RichText::new(t).font(bold(15.0)));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if shell::accent(ui, p.photos() > 0 && !s.busy(), "Fill in the names …") {
                    s.ask = Some(Ask::Names);
                }
            });
        });
        ui.label(
            RichText::new("The names come from the nearest town in the built-in list, so near a town border they can be the neighbour's.")
                .color(colors::muted())
                .small(),
        );
        let row = |ui: &mut egui::Ui, (n, files): &(cs_app::places::Names, Vec<String>)| {
            ui.label(format!("{} — {}", n.label(), plural(files.len(), "photo", "photos")));
        };
        p.groups.iter().take(5).for_each(|g| row(ui, g));
        if p.groups.len() > 5 {
            egui::CollapsingHeader::new(format!("{} more", plural(p.groups.len() - 5, "place", "places")))
                .show(ui, |ui| p.groups.iter().skip(5).for_each(|g| row(ui, g)));
        }
        if !p.unknown.is_empty() {
            let t = plural(p.unknown.len(), "photo is", "photos are");
            ui.label(
                RichText::new(format!(
                    "{t} too far from any town, or too close to a border, to name for certain: left alone."
                ))
                .color(colors::muted()),
            );
        }
    });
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
        ui.label(RichText::new("No place found. Try another spelling or a bigger town nearby.").color(colors::muted()));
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
            job.append(&format!("{title}\n"), 0.0, egui::TextFormat::simple(bold(15.0), colors::text()));
            job.append(&sub, 0.0, egui::TextFormat::simple(FontId::proportional(12.5), colors::muted()));
            job.wrap.max_width = w - 24.0;
            let b = egui::Button::new(job)
                .min_size(vec2(w, 52.0))
                .fill(if on { colors::accent().gamma_multiply(0.22) } else { colors::cell() })
                .stroke(Stroke::new(1.0, if on { colors::accent() } else { colors::cell_hover() }));
            if ui.add_sized([w, 52.0], b).clicked() {
                s.map_note = None;
                s.middle = match &t {
                    Target::Region { name, code, .. } => {
                        found.regions.iter().find(|r| &r.name == name && &r.code == code).map(|r| (r.lat, r.lon))
                    }
                    Target::Country { code, .. } => {
                        found.countries.iter().find(|c| &c.code == code).map(|c| (c.lat, c.lon))
                    }
                    _ => None,
                };
                s.target = Some(t);
            }
        }
    });
}

fn foot(s: &mut PlacesScr, ui: &mut egui::Ui, ctx: &egui::Context) {
    if let Some((d, t)) = s.working {
        let note = if s.wrote_names { None } else { s.target.as_ref().map(label_of) };
        let note = note.unwrap_or_else(|| "Names for the map positions".into());
        if crate::work::panel(
            ui,
            "places",
            &crate::work::Job {
                tone: crate::work::Tone::Places,
                title: "Adding the place",
                note: &note,
                done: d as u64,
                total: t as u64,
                unit: "photos",
            },
            true,
        ) {
            s.cancel.store(true, Ordering::Relaxed);
        }
        return;
    }
    ui.horizontal(|ui| {
        let t = s.target.as_ref().map_or("Choose a place above.".to_string(), |t| format!("Place: {}", label_of(t)));
        ui.label(RichText::new(t).color(colors::muted()));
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
    let Some(r) = s.report.as_ref() else { return };
    let (changed, failed, run) = (r.changed, r.failed.clone(), r.run.clone());
    let what = match s.target.as_ref().filter(|_| !s.wrote_names) {
        Some(t) => format!("“{}” was added", label_of(t)),
        None => "The place names were added".to_string(),
    };
    card(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new(icons::CHECK_CIRCLE).size(44.0).color(colors::green()));
            ui.vertical(|ui| {
                ui.label(RichText::new(format!("{what} to {}", plural(changed, "photo", "photos"))).font(bold(22.0)));
                ui.label(
                    RichText::new(
                        "A copy of each photo was kept first, in .chronosort\\place-backups inside the folder.",
                    )
                    .color(colors::muted()),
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
            crate::work::wait(ui, crate::work::Tone::Places, "Undoing …");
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
        Ask::Names => {
            let p = s.plan.clone().unwrap_or_default();
            (
                format!("Fill in the names of {}?", plural(p.groups.len(), "place", "places")),
                format!(
                    "Town, area and country are written into {}. The map positions stay as they are.\n\nThis changes \
                     these files. A copy of each photo is kept first, so you can undo it.",
                    plural(p.photos(), "photo", "photos")
                ),
                "Fill in the names",
            )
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
            let b = egui::Button::new(RichText::new(format!("  {button}  ")).color(colors::on_accent()))
                .fill(colors::accent());
            yes = ui.add(b).clicked();
            no = ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(Key::Escape));
        });
    });
    if yes {
        match s.ask.take() {
            Some(Ask::Apply) => s.apply(ctx),
            Some(Ask::Names) => s.apply_names(ctx),
            Some(Ask::Undo(run)) => s.undo(run, ctx),
            None => {}
        }
    } else if no {
        s.ask = None;
    }
}
