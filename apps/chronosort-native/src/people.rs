//! People, like the Tauri app's People screen: find the faces in a folder (read only), see them grouped by
//! likeness, name a group to remember that person (recognised again next time), split wrong faces off, merge
//! groups, and look after the people already named (rename, birth year, same person as …, forget). Everything
//! happens on this PC. Logic: `cs_app::people`.
//!
//! In a group: click faces to choose them (then "Split off") · double-click a face to see its photo in Explorer
//! · type a name and press Enter to remember the group.

use crate::shell::{card, chip, page, primary};
use crate::sortflow::plural;
use crate::{App, bold, colors, icons};
use cs_app::people::{FaceSession, PersonRow, Suggestion};
use egui::{Align2, Color32, FontId, Key, RichText, Sense, Stroke, StrokeKind, TextureHandle, vec2};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

/// Faces shown per group before "+N more".
const STRIP: usize = 16;

#[derive(PartialEq, Clone, Copy)]
enum Phase {
    Pick,
    Scanning,
    Results,
}

struct Group {
    id: u64,
    faces: Vec<usize>,
    suggestion: Option<Suggestion>,
    name: String,
    saved: Option<String>,
    pick: bool,
}

enum Ask {
    ForgetAll,
    Forget(i64, String, usize),
    Merge(i64, String, i64, String),
}

enum Msg {
    Progress(usize, usize),
    Found(Box<Result<FaceSession, String>>),
    Face(u64, usize, Option<image::RgbImage>),
}

pub struct People {
    pending: Option<PathBuf>,
    folder: String,
    phase: Phase,
    progress: (usize, usize),
    session: Option<Arc<FaceSession>>,
    /// Changes with each search, so late face crops of an old one are dropped.
    gen_: u64,
    groups: Vec<Group>,
    next_id: u64,
    chosen: HashSet<(u64, usize)>,
    open: HashSet<u64>,
    show_singles: bool,
    known: Vec<PersonRow>,
    covers: HashMap<i64, Option<TextureHandle>>,
    renaming: Option<(i64, String)>,
    born: HashMap<i64, String>,
    merge_to: HashMap<i64, i64>,
    ask: Option<Ask>,
    error: Option<String>,
    notice: Option<String>,
    faces: HashMap<usize, Option<TextureHandle>>,
    requested: HashSet<usize>,
    workers: Arc<AtomicUsize>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
}

impl Default for People {
    fn default() -> Self {
        let (tx, rx) = channel();
        Self {
            pending: None,
            folder: String::new(),
            phase: Phase::Pick,
            progress: (0, 0),
            session: None,
            gen_: 0,
            groups: Vec::new(),
            next_id: 1,
            chosen: HashSet::new(),
            open: HashSet::new(),
            show_singles: true,
            known: Vec::new(),
            covers: HashMap::new(),
            renaming: None,
            born: HashMap::new(),
            merge_to: HashMap::new(),
            ask: None,
            error: None,
            notice: None,
            faces: HashMap::new(),
            requested: HashSet::new(),
            workers: Arc::new(AtomicUsize::new(0)),
            tx,
            rx,
        }
    }
}

impl People {
    pub fn busy(&self) -> bool {
        self.phase == Phase::Scanning
    }
    pub fn popup(&self) -> bool {
        self.ask.is_some() || self.renaming.is_some()
    }
    pub fn in_progress(&self) -> bool {
        self.phase == Phase::Results
    }
    pub fn state_text(&self) -> Vec<String> {
        let mut v = vec![format!(
            "people.phase={} people.known={} people.error={:?} people.notice={:?}",
            match self.phase {
                Phase::Pick => "pick",
                Phase::Scanning => "scanning",
                Phase::Results => "results",
            },
            self.known.len(),
            self.error,
            self.notice
        )];
        if let Some(s) = &self.session {
            v.push(format!(
                "people.photos={} people.faces={} people.groups={} people.saved={}",
                s.scan.photos,
                s.scan.faces.len(),
                self.groups.len(),
                self.groups.iter().filter(|g| g.saved.is_some()).count()
            ));
        }
        v
    }

    /// Look for faces in this folder (from the sort flow's Overview).
    pub fn find_in(&mut self, folder: PathBuf) {
        self.pending = Some(folder);
    }

    /// The screen was opened: read the people already named.
    pub fn shown(&mut self, data: &Path, _ctx: &egui::Context) {
        self.refresh_known(data);
    }

    fn refresh_known(&mut self, data: &Path) {
        match cs_app::people::list(data) {
            Ok(k) => {
                self.known = k;
                self.covers.clear();
                self.born = self
                    .known
                    .iter()
                    .map(|p| (p.id, p.birth_year.map(|y| y.to_string()).unwrap_or_default()))
                    .collect();
            }
            Err(e) => self.error = Some(e),
        }
    }

    fn group(&mut self, faces: Vec<usize>, suggestion: Option<Suggestion>) -> Group {
        let name = suggestion.as_ref().filter(|s| s.sure()).map(|s| s.name.clone()).unwrap_or_default();
        self.next_id += 1;
        Group { id: self.next_id, faces, suggestion, name, saved: None, pick: false }
    }

    fn start_scan(&mut self, data: &Path, years: HashMap<String, i16>, ctx: &egui::Context) {
        self.error = None;
        self.notice = None;
        self.phase = Phase::Scanning;
        self.progress = (0, 0);
        let (tx, ctx, data, root) =
            (self.tx.clone(), ctx.clone(), data.to_path_buf(), PathBuf::from(self.folder.trim()));
        std::thread::spawn(move || {
            let (tx2, c2) = (tx.clone(), ctx.clone());
            let last = std::sync::Mutex::new(Instant::now() - Duration::from_secs(1));
            let progress = move |d: usize, t: usize| {
                if let Ok(mut l) = last.lock()
                    && (l.elapsed() > Duration::from_millis(80) || d == t)
                {
                    *l = Instant::now();
                    let _ = tx2.send(Msg::Progress(d, t));
                    c2.request_repaint();
                }
            };
            let r = cs_app::people::find_faces(&data, &root, years, &progress);
            let _ = tx.send(Msg::Found(Box::new(r)));
            ctx.request_repaint();
        });
    }

    fn poll(&mut self, ctx: &egui::Context) {
        let msgs: Vec<Msg> = self.rx.try_iter().collect();
        for m in msgs {
            match m {
                Msg::Progress(d, t) => self.progress = (d, t),
                Msg::Found(r) => match *r {
                    Ok(s) => {
                        self.gen_ += 1;
                        self.faces.clear();
                        self.requested.clear();
                        self.chosen.clear();
                        self.open.clear();
                        let pairs: Vec<(Vec<usize>, Option<Suggestion>)> =
                            s.scan.groups.iter().cloned().zip(s.suggestions.iter().cloned()).collect();
                        self.groups = pairs.into_iter().map(|(f, sg)| self.group(f, sg)).collect();
                        self.session = Some(Arc::new(s));
                        self.phase = Phase::Results;
                    }
                    Err(e) => {
                        self.error = Some(e);
                        self.phase = Phase::Pick;
                    }
                },
                Msg::Face(g, i, img) => {
                    if g == self.gen_ {
                        let tex = img.map(|c| {
                            let ci = egui::ColorImage::from_rgb([c.width() as usize, c.height() as usize], c.as_raw());
                            ctx.load_texture(format!("face-{g}-{i}"), ci, egui::TextureOptions::LINEAR)
                        });
                        self.faces.insert(i, tex);
                    }
                }
            }
        }
    }

    /// The crop of face `i` if ready; asks the workers for it otherwise.
    fn face(&mut self, i: usize, ctx: &egui::Context) -> Option<&TextureHandle> {
        if !self.faces.contains_key(&i) && self.requested.insert(i) {
            self.spawn_crops(vec![i], ctx);
        }
        self.faces.get(&i).and_then(|t| t.as_ref())
    }

    fn spawn_crops(&self, list: Vec<usize>, ctx: &egui::Context) {
        let Some(s) = self.session.clone() else { return };
        let (tx, ctx, g, workers) = (self.tx.clone(), ctx.clone(), self.gen_, self.workers.clone());
        workers.fetch_add(1, Ordering::Relaxed);
        std::thread::spawn(move || {
            for i in list {
                let _ = tx.send(Msg::Face(g, i, s.crop(i).ok()));
                ctx.request_repaint();
            }
            workers.fetch_sub(1, Ordering::Relaxed);
        });
    }

    fn cover(&mut self, data: &Path, id: i64, ctx: &egui::Context) -> Option<TextureHandle> {
        self.covers
            .entry(id)
            .or_insert_with(|| {
                let jpg = cs_app::people::cover(data, id)?;
                let img = image::load_from_memory(&jpg).ok()?.to_rgb8();
                let ci = egui::ColorImage::from_rgb([img.width() as usize, img.height() as usize], img.as_raw());
                Some(ctx.load_texture(format!("person-{id}"), ci, egui::TextureOptions::LINEAR))
            })
            .clone()
    }

    fn save(&mut self, data: &Path, gi: usize, person: Option<i64>) {
        self.error = None;
        self.notice = None;
        let Some(s) = self.session.clone() else { return };
        let g = &self.groups[gi];
        let name = g.name.trim().to_string();
        if person.is_none() && name.is_empty() {
            self.error = Some("Please type a name first.".into());
            return;
        }
        let who = if person.is_some() {
            g.suggestion.as_ref().map(|s| s.name.clone()).unwrap_or_default()
        } else {
            name.clone()
        };
        if g.saved.as_deref() == Some(who.as_str()) {
            return; // already remembered
        }
        match s.save_person(data, (!name.is_empty()).then_some(name.as_str()), person, &g.faces) {
            Ok(_) => {
                let n = g.faces.len();
                let g = &mut self.groups[gi];
                g.saved = Some(who.clone());
                g.pick = false;
                self.notice = Some(format!("{}  {} remembered as {who}.", icons::CHECK, plural(n, "face", "faces")));
                self.refresh_known(data);
            }
            Err(e) => self.error = Some(e),
        }
    }

    fn resuggest(&mut self, data: &Path, gi: usize) {
        let Some(s) = self.session.clone() else { return };
        let sg = s.suggest(data, &self.groups[gi].faces);
        let g = &mut self.groups[gi];
        if g.name.is_empty()
            && let Some(x) = sg.as_ref().filter(|x| x.sure())
        {
            g.name = x.name.clone();
        }
        g.suggestion = sg;
    }

    /// The chosen faces of a group leave it and become a group of their own.
    fn split_off(&mut self, data: &Path, gi: usize) {
        let id = self.groups[gi].id;
        let sel: Vec<usize> =
            self.groups[gi].faces.iter().copied().filter(|&i| self.chosen.contains(&(id, i))).collect();
        if sel.is_empty() || sel.len() == self.groups[gi].faces.len() {
            return;
        }
        self.groups[gi].faces.retain(|i| !sel.contains(i));
        self.groups[gi].saved = None;
        for i in &sel {
            self.chosen.remove(&(id, *i));
        }
        let n = self.group(sel, None);
        self.groups.insert(gi + 1, n);
        self.resuggest(data, gi);
        self.resuggest(data, gi + 1);
    }

    fn merge_picked(&mut self, data: &Path) {
        let idx: Vec<usize> = (0..self.groups.len()).filter(|&i| self.groups[i].pick).collect();
        let Some((&first, rest)) = idx.split_first() else { return };
        if rest.is_empty() {
            return;
        }
        let mut all = Vec::new();
        for &i in rest.iter().rev() {
            all.extend(self.groups.remove(i).faces);
        }
        let g = &mut self.groups[first];
        g.faces.extend(all);
        g.saved = None;
        g.pick = false;
        self.resuggest(data, first);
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
    let data = app.data_root.clone();
    let mut p = std::mem::take(&mut app.people);
    p.poll(&ctx);
    if let Some(f) = p.pending.take()
        && !p.busy()
    {
        p.folder = f.display().to_string();
        p.groups.clear();
        p.session = None;
        let years = app.sortflow.years_for(&f);
        p.start_scan(&data, years, &ctx);
    }
    let mut go_settings = false;
    page(ui, "people", 1240.0, |ui| {
        ui.label(RichText::new("People").font(bold(26.0)));
        ui.label(
            RichText::new(
                "ChronoSort finds faces in your photos and groups the ones that look alike. Give a group a name and \
                 ChronoSort will recognise that person in other photos too. All of this happens on this PC.",
            )
            .color(colors::MUTED),
        );
        ui.add_space(10.0);
        if let Some(e) = p.error.clone() {
            problem(ui, &e);
            if e.contains("Settings") && ui.button(format!("{}  Open Settings", icons::SETTINGS)).clicked() {
                go_settings = true;
            }
            ui.add_space(6.0);
        }
        if let Some(n) = &p.notice {
            ui.label(RichText::new(n).color(colors::GREEN).strong());
            ui.add_space(6.0);
        }
        if !p.known.is_empty() {
            known(&mut p, ui, &data, &ctx);
            ui.add_space(12.0);
        }
        if p.phase != Phase::Results {
            pick(&mut p, ui, &data, &ctx, app);
        } else {
            results(&mut p, ui, &data, &ctx);
        }
    });
    questions(&mut p, ui, &data);
    app.people = p;
    if go_settings {
        app.go(crate::shell::Screen::Settings);
    }
}

fn known(p: &mut People, ui: &mut egui::Ui, data: &Path, ctx: &egui::Context) {
    card(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("People you have named ({})", p.known.len())).font(bold(18.0)));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("Forget everyone…").on_hover_text("Delete all names and remembered faces").clicked()
                {
                    p.ask = Some(Ask::ForgetAll);
                }
            });
        });
        ui.add_space(6.0);
        let people = p.known.clone();
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Min).with_main_wrap(true), |ui| {
            ui.spacing_mut().item_spacing = vec2(10.0, 10.0);
            for k in &people {
                ui.allocate_ui_with_layout(vec2(372.0, 0.0), egui::Layout::left_to_right(egui::Align::Min), |ui| {
                    egui::Frame::new()
                        .stroke(Stroke::new(1.0, colors::CELL_HOVER))
                        .corner_radius(8.0)
                        .inner_margin(8.0)
                        .show(ui, |ui| {
                            ui.set_width(354.0);
                            ui.horizontal_top(|ui| {
                                let (r, _) = ui.allocate_exact_size(vec2(64.0, 64.0), Sense::hover());
                                ui.painter().circle_filled(r.center(), 32.0, colors::CELL);
                                if let Some(t) = p.cover(data, k.id, ctx) {
                                    egui::Image::new((t.id(), vec2(64.0, 64.0))).corner_radius(32.0).paint_at(ui, r);
                                } else {
                                    ui.painter().text(
                                        r.center(),
                                        Align2::CENTER_CENTER,
                                        icons::PERSON,
                                        FontId::proportional(26.0),
                                        colors::MUTED,
                                    );
                                }
                                ui.vertical(|ui| {
                                    person_info(p, ui, data, k);
                                });
                            });
                        });
                });
            }
        });
    });
}

fn person_info(p: &mut People, ui: &mut egui::Ui, data: &Path, k: &PersonRow) {
    let renaming = p.renaming.as_ref().is_some_and(|r| r.0 == k.id);
    if renaming {
        let mut done = false;
        let mut cancel = false;
        ui.horizontal(|ui| {
            if let Some((_, name)) = &mut p.renaming {
                let r = ui.add(egui::TextEdit::singleline(name).char_limit(60).desired_width(140.0));
                if !r.has_focus() && !r.lost_focus() {
                    r.request_focus();
                }
                done = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            }
            done |= ui.small_button("OK").clicked();
            cancel = ui.small_button("Cancel").clicked() || ui.input(|i| i.key_pressed(Key::Escape));
        });
        if done && let Some((id, name)) = p.renaming.take() {
            match cs_app::people::rename(data, id, &name) {
                Ok(()) => p.refresh_known(data),
                Err(e) => p.error = Some(e),
            }
        } else if cancel {
            p.renaming = None;
        }
    } else {
        ui.add(egui::Label::new(RichText::new(&k.name).font(bold(16.0))).truncate());
    }
    let years = match (k.years.first(), k.years.last()) {
        (Some(a), Some(b)) if a == b => format!(" · {a}"),
        (Some(a), Some(b)) => format!(" · {a}–{b}"),
        _ => String::new(),
    };
    ui.label(RichText::new(format!("{}{years}", plural(k.samples, "face", "faces"))).color(colors::MUTED).small());
    ui.horizontal(|ui| {
        ui.label(RichText::new("Born").color(colors::MUTED).small())
            .on_hover_text("Optional. Photos with this person can then not be dated before this year.");
        let txt = p.born.entry(k.id).or_default();
        let r = ui.add(egui::TextEdit::singleline(txt).hint_text("year").desired_width(56.0));
        if r.lost_focus() {
            let t = txt.trim().to_string();
            let year = if t.is_empty() { Ok(None) } else { t.parse::<i16>().map(Some).map_err(|_| ()) };
            match year {
                Ok(y) if y != k.birth_year => match cs_app::people::set_birth_year(data, k.id, y) {
                    Ok(()) => {
                        p.error = None;
                        p.refresh_known(data);
                    }
                    Err(e) => p.error = Some(e),
                },
                Ok(_) => {}
                Err(()) => p.error = Some("Please type a year, e.g. 1985.".into()),
            }
        }
    });
    ui.horizontal(|ui| {
        if ui.small_button("Rename").clicked() {
            p.renaming = Some((k.id, k.name.clone()));
        }
        if ui.small_button("Forget").clicked() {
            p.ask = Some(Ask::Forget(k.id, k.name.clone(), k.samples));
        }
        if p.known.len() > 1 {
            let others: Vec<(i64, String)> =
                p.known.iter().filter(|o| o.id != k.id).map(|o| (o.id, o.name.clone())).collect();
            let cur = p.merge_to.get(&k.id).copied();
            let label = cur
                .and_then(|c| others.iter().find(|o| o.0 == c))
                .map_or("Same person as…".to_string(), |o| o.1.clone());
            egui::ComboBox::from_id_salt(("merge", k.id)).selected_text(label).width(130.0).show_ui(ui, |ui| {
                for (id, name) in &others {
                    if ui.selectable_label(cur == Some(*id), name).clicked() {
                        p.merge_to.insert(k.id, *id);
                    }
                }
            });
            if let Some(t) = cur
                && ui.small_button("Merge").clicked()
                && let Some(o) = others.iter().find(|o| o.0 == t)
            {
                p.ask = Some(Ask::Merge(t, o.1.clone(), k.id, k.name.clone()));
            }
        }
    });
}

fn pick(p: &mut People, ui: &mut egui::Ui, data: &Path, ctx: &egui::Context, app: &App) {
    card(ui, |ui| {
        ui.label(RichText::new("Folder with photos").font(bold(15.0)));
        let busy = p.busy();
        ui.add_enabled_ui(!busy, |ui| {
            crate::shell::folder_row(ui, "people-folder", &mut p.folder, "Folder with photos of people");
        });
        ui.label(
            RichText::new("Photos are only read, never changed. Sub-folders are included. About 10 photos per second.")
                .color(colors::MUTED)
                .small(),
        );
        ui.separator();
        ui.horizontal(|ui| {
            if busy {
                ui.vertical(|ui| {
                    ui.set_width(420.0);
                    let (d, t) = p.progress;
                    let f = if t > 0 { d as f32 / t as f32 } else { 0.0 };
                    ui.add(egui::ProgressBar::new(f).animate(d == 0).desired_height(10.0));
                    let txt = if d > 0 {
                        format!("Looked at {d} of {t} photos")
                    } else {
                        "Loading the face recognition and listing the photos …".into()
                    };
                    ui.label(RichText::new(txt).color(colors::MUTED));
                });
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if primary(ui, !p.folder.trim().is_empty() && !busy, "Find faces") {
                    let years = app.sortflow.years_for(Path::new(p.folder.trim()));
                    p.start_scan(data, years, ctx);
                }
            });
        });
    });
}

fn results(p: &mut People, ui: &mut egui::Ui, data: &Path, ctx: &egui::Context) {
    let Some(s) = p.session.clone() else { return };
    let multi: Vec<usize> = (0..p.groups.len()).filter(|&i| p.groups[i].faces.len() > 1).collect();
    let singles: Vec<usize> = (0..p.groups.len()).filter(|&i| p.groups[i].faces.len() == 1).collect();
    let mut leave = false;
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(
                RichText::new(format!(
                    "{} in {}",
                    plural(s.scan.faces.len(), "face", "faces"),
                    plural(s.scan.photos_with_faces, "photo", "photos")
                ))
                .font(bold(22.0)),
            );
            ui.label(
                RichText::new(format!(
                    "{} looked at · {} of faces that look alike · {} seen only once",
                    plural(s.scan.photos, "photo", "photos"),
                    plural(multi.len(), "group", "groups"),
                    plural(singles.len(), "face", "faces")
                ))
                .color(colors::MUTED),
            );
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
            leave = ui.button(format!("{}  Another folder", icons::BACK)).clicked();
        });
    });
    if leave {
        // Not in the middle of drawing the groups: the indexes above would point into an empty list.
        p.phase = Phase::Pick;
        p.groups.clear();
        p.session = None;
        p.notice = None;
        return;
    }
    ui.label(
        RichText::new(
            "Type a name and press Enter to remember a group. A face in the wrong group? Click it, then Split off. Two \
             groups are the same person? Tick both, then Merge. Double-click a face to see its photo in Explorer.",
        )
        .color(colors::MUTED),
    );
    ui.add_space(8.0);
    let picked = p.groups.iter().filter(|g| g.pick).count();
    if picked > 1 {
        egui::Frame::new()
            .stroke(Stroke::new(1.5, colors::ACCENT))
            .fill(colors::PANEL)
            .corner_radius(8.0)
            .inner_margin(10.0)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("{} ticked", plural(picked, "group", "groups"))).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if crate::shell::accent(ui, true, "Merge into one group") {
                            p.merge_picked(data);
                        }
                        if ui.button("Untick").clicked() {
                            p.groups.iter_mut().for_each(|g| g.pick = false);
                        }
                    });
                });
            });
        ui.add_space(8.0);
    }
    let names: Vec<String> = p.known.iter().map(|k| k.name.clone()).collect();
    for gi in multi {
        if gi >= p.groups.len() {
            break;
        }
        group_card(p, ui, data, ctx, &s, gi, &names);
        ui.add_space(10.0);
    }
    // Merging or splitting above may have changed the list: take the single faces afresh.
    let singles: Vec<usize> = (0..p.groups.len()).filter(|&i| p.groups[i].faces.len() == 1).collect();
    if !singles.is_empty() {
        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("Faces seen only once ({})", singles.len())).strong());
                ui.label(
                    RichText::new("Tick faces of the same person and merge them, or name one on its own.")
                        .color(colors::MUTED)
                        .small(),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button(if p.show_singles { "Hide" } else { "Show" }).clicked() {
                        p.show_singles = !p.show_singles;
                    }
                });
            });
            if p.show_singles {
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Min).with_main_wrap(true), |ui| {
                    ui.spacing_mut().item_spacing = vec2(10.0, 10.0);
                    for gi in singles {
                        ui.allocate_ui_with_layout(
                            vec2(112.0, 0.0),
                            egui::Layout::top_down(egui::Align::Center),
                            |ui| {
                                ui.set_width(112.0);
                                single(p, ui, data, ctx, &s, gi);
                            },
                        );
                    }
                });
            }
        });
    }
    if !s.scan.errors.is_empty() {
        ui.add_space(8.0);
        egui::CollapsingHeader::new(format!("{} could not be read", plural(s.scan.errors.len(), "photo", "photos")))
            .show(ui, |ui| {
                for (path, e) in &s.scan.errors {
                    ui.label(RichText::new(format!("{path}: {e}")).monospace().small());
                }
            });
    }
}

/// One face picture; returns (clicked, double-clicked).
fn face_button(
    p: &mut People,
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    s: &FaceSession,
    i: usize,
    side: f32,
    border: Option<Color32>,
) -> (bool, bool) {
    let (r, resp) = ui.allocate_exact_size(vec2(side, side), Sense::click());
    ui.painter().rect_filled(r, 8.0, colors::CELL);
    match p.face(i, ctx) {
        Some(t) => {
            ui.painter().image(
                t.id(),
                r.shrink(3.0),
                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
        None => {
            ui.painter().text(r.center(), Align2::CENTER_CENTER, "…", FontId::proportional(16.0), colors::MUTED);
        }
    }
    let b = border.or(resp.hovered().then_some(colors::CELL_HOVER));
    if let Some(c) = b {
        ui.painter().rect_stroke(r, 8.0, Stroke::new(3.0, c), StrokeKind::Inside);
    }
    let rel = s.scan.faces.get(i).map(|f| f.rel.clone()).unwrap_or_default();
    let resp = resp.on_hover_text(rel);
    (resp.clicked(), resp.double_clicked())
}

fn reveal(p: &mut People, s: &FaceSession, i: usize) {
    match s.photo(i) {
        Ok(path) => {
            if let Err(e) = cs_platform::show_file_in_file_manager(&path) {
                p.error = Some(e.to_string());
            }
        }
        Err(e) => p.error = Some(e),
    }
}

#[allow(clippy::too_many_arguments)]
fn group_card(
    p: &mut People,
    ui: &mut egui::Ui,
    data: &Path,
    ctx: &egui::Context,
    s: &FaceSession,
    gi: usize,
    names: &[String],
) {
    let saved = p.groups[gi].saved.is_some();
    let stroke = if saved { colors::GREEN } else { colors::CELL_HOVER };
    egui::Frame::new()
        .fill(colors::PANEL)
        .stroke(Stroke::new(1.0, stroke))
        .corner_radius(10.0)
        .inner_margin(14.0)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let id = p.groups[gi].id;
            ui.horizontal_wrapped(|ui| {
                let g = &mut p.groups[gi];
                ui.checkbox(&mut g.pick, RichText::new(plural(g.faces.len(), "face", "faces")).strong());
                let photos: HashSet<&str> =
                    g.faces.iter().filter_map(|&i| s.scan.faces.get(i)).map(|f| f.rel.as_str()).collect();
                let mut years: Vec<i16> = g.faces.iter().filter_map(|&i| s.year_of(i)).collect();
                years.sort_unstable();
                years.dedup();
                let ys = match (years.first(), years.last()) {
                    (Some(a), Some(b)) if a == b => format!(" · {a}"),
                    (Some(a), Some(b)) => format!(" · {a}–{b}"),
                    _ => String::new(),
                };
                ui.label(
                    RichText::new(format!("in {}{ys}", plural(photos.len(), "photo", "photos")))
                        .color(colors::MUTED)
                        .small(),
                );
            });
            let (sugg, saved_name) = (p.groups[gi].suggestion.clone(), p.groups[gi].saved.clone());
            let mut yes = None;
            if (sugg.is_some() && saved_name.is_none()) || saved_name.is_some() {
                ui.horizontal(|ui| {
                    if let (Some(sg), None) = (&sugg, &saved_name) {
                        let pct = (sg.similarity * 100.0).round();
                        if sg.sure() {
                            chip(ui, &format!("Looks like {} ({pct} % alike)", sg.name), colors::ACCENT, None);
                        } else {
                            chip(
                                ui,
                                &format!("Might be {}? ({pct} % alike)", sg.name),
                                colors::MUTED,
                                Some("Only a weak resemblance: please check the faces before saying yes"),
                            );
                        }
                        if ui.small_button(format!("Yes, that's {}", sg.name)).clicked() {
                            yes = Some(sg.person_id);
                        }
                    }
                    if let Some(n) = &saved_name {
                        chip(ui, &format!("{}  {n}", icons::CHECK), colors::GREEN, None);
                    }
                });
            }
            if let Some(pid) = yes {
                p.save(data, gi, Some(pid));
            }
            ui.add_space(4.0);
            let faces = p.groups[gi].faces.clone();
            let all = p.open.contains(&id);
            let mut toggle = None;
            let mut show = None;
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Min).with_main_wrap(true), |ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                for &i in faces.iter().take(if all { usize::MAX } else { STRIP }) {
                    let sel = p.chosen.contains(&(id, i));
                    let (c, dc) = face_button(p, ui, ctx, s, i, 76.0, sel.then_some(colors::RED));
                    if dc {
                        show = Some(i);
                    } else if c {
                        toggle = Some(i);
                    }
                }
                if !all
                    && faces.len() > STRIP
                    && ui.add_sized([76.0, 76.0], egui::Button::new(format!("+{} more", faces.len() - STRIP))).clicked()
                {
                    p.open.insert(id);
                }
            });
            if let Some(i) = show {
                reveal(p, s, i);
            } else if let Some(i) = toggle
                && !p.chosen.remove(&(id, i))
            {
                p.chosen.insert((id, i));
            }
            ui.add_space(6.0);
            let chosen_n = faces.iter().filter(|&&i| p.chosen.contains(&(id, i))).count();
            let mut do_save = false;
            let mut split = false;
            ui.horizontal(|ui| {
                if chosen_n > 0
                    && ui
                        .add_enabled(
                            chosen_n < faces.len(),
                            egui::Button::new(format!(
                                "Split off {} (not this person)",
                                plural(chosen_n, "face", "faces")
                            ))
                            .small(),
                        )
                        .clicked()
                {
                    split = true;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let g = &mut p.groups[gi];
                    let can = !g.name.trim().is_empty() && g.saved.as_deref() != Some(g.name.trim());
                    if crate::shell::accent(ui, can, "Save") {
                        do_save = true;
                    }
                    let r = ui.add(
                        egui::TextEdit::singleline(&mut g.name)
                            .hint_text("Who is this?")
                            .char_limit(60)
                            .desired_width(220.0),
                    );
                    if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        do_save = true;
                    }
                    known_menu(ui, &mut g.name, names, ("names", id));
                });
            });
            if split {
                p.split_off(data, gi);
            } else if do_save {
                p.save(data, gi, None);
            }
        });
}

/// "Known ▾": fill in the name of someone already named.
fn known_menu(ui: &mut egui::Ui, name: &mut String, names: &[String], id: (&str, u64)) {
    if names.is_empty() {
        return;
    }
    egui::ComboBox::from_id_salt(id).selected_text("Known").width(80.0).show_ui(ui, |ui| {
        for n in names {
            if ui.selectable_label(name == n, n).clicked() {
                *name = n.clone();
            }
        }
    });
}

fn single(p: &mut People, ui: &mut egui::Ui, data: &Path, ctx: &egui::Context, s: &FaceSession, gi: usize) {
    let i = p.groups[gi].faces[0];
    let pick = p.groups[gi].pick;
    let (c, dc) = face_button(p, ui, ctx, s, i, 96.0, pick.then_some(colors::ACCENT));
    if dc {
        reveal(p, s, i);
    } else if c {
        p.groups[gi].pick = !pick;
    }
    let g = &mut p.groups[gi];
    if let Some(n) = &g.saved {
        chip(ui, &format!("{}  {n}", icons::CHECK), colors::GREEN, None);
        return;
    }
    if let Some(sg) = &g.suggestion {
        let maybe = if sg.sure() { "" } else { "maybe " };
        ui.label(RichText::new(format!("{maybe}{}?", sg.name)).color(colors::MUTED).small())
            .on_hover_text(format!("{:.0} % alike", sg.similarity * 100.0));
    }
    let r = ui.add(egui::TextEdit::singleline(&mut g.name).hint_text("Name").char_limit(60).desired_width(104.0));
    if r.lost_focus() && ui.input(|k| k.key_pressed(Key::Enter)) {
        p.save(data, gi, None);
    }
}

fn questions(p: &mut People, ui: &mut egui::Ui, data: &Path) {
    let Some(a) = &p.ask else { return };
    let (title, text, button) = match a {
        Ask::ForgetAll => (
            format!("Forget all {}?", plural(p.known.len(), "person", "people")),
            "Every name and every remembered face is deleted from ChronoSort. Your photos are not touched. This cannot be undone.".to_string(),
            "Forget everyone",
        ),
        Ask::Forget(_, name, n) => (
            format!("Forget {name}?"),
            format!(
                "The name and the {} are deleted from ChronoSort. Your photos are not touched.",
                plural(*n, "remembered face", "remembered faces")
            ),
            "Forget",
        ),
        Ask::Merge(_, keep, _, other) => (
            format!("{other} and {keep} are the same person?"),
            format!("All faces of {other} move to {keep}."),
            "Yes, merge",
        ),
    };
    let mut yes = false;
    let mut no = false;
    egui::Modal::new(egui::Id::unique("people-ask")).show(ui.ctx(), |ui| {
        ui.set_width(460.0);
        ui.label(RichText::new(&title).font(bold(18.0)));
        ui.add_space(6.0);
        ui.label(&text);
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            let b = egui::Button::new(RichText::new(format!("  {button}  ")).color(Color32::WHITE)).fill(colors::RED);
            yes = ui.add(b).clicked();
            no = ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(Key::Escape));
        });
    });
    if yes {
        let r = match p.ask.take() {
            Some(Ask::ForgetAll) => {
                cs_app::people::forget_everyone(data).map(|_| "Everyone was forgotten.".to_string())
            }
            Some(Ask::Forget(id, name, _)) => {
                cs_app::people::forget(data, id).map(|_| format!("{name} was forgotten."))
            }
            Some(Ask::Merge(keep, kn, other, on)) => {
                p.merge_to.remove(&other);
                cs_app::people::merge(data, keep, other).map(|_| format!("{on} merged into {kn}."))
            }
            None => Ok(String::new()),
        };
        match r {
            Ok(n) => p.notice = Some(n),
            Err(e) => p.error = Some(e),
        }
        p.refresh_known(data);
    } else if no {
        p.ask = None;
    }
}
