//! People, like the Tauri app's People screen: find the faces in a folder (read only), see them grouped by
//! likeness, name a group to remember that person (recognised again next time), split wrong faces off, merge
//! groups, and look after the people already named (rename, birth year, same person as …, forget). Everything
//! happens on this PC. Logic: `cs_app::people`.
//!
//! Click faces to tick them, in any groups: the bar at the bottom names them all, or makes one group of them ·
//! double-click a face to see its photo in Explorer · type a name and press Enter to remember a whole group ·
//! "Sort the rest again" leaves out the faces that have a name and groups the others afresh.

use crate::shell::{card, chip, page, primary};
use crate::sortflow::plural;
use crate::{App, bold, colors, icons};
use cs_app::people::{Answers, FaceSession, Named, PersonRow, Sorted, Suggestion};
use egui::{Align2, Color32, FontId, Key, RichText, Sense, Stroke, StrokeKind, TextureHandle, vec2};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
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
    /// Remembered as this person.
    saved: Option<String>,
    person: Option<i64>,
    /// Left out of the sorting: shown under "Already named".
    done: bool,
}

enum Ask {
    ForgetAll,
    Forget(i64, String, usize),
    Merge(i64, String, i64, String),
    /// Write the names into these photos.
    Write(Vec<cs_app::facetags::Photo>),
}

enum Msg {
    Progress(usize, usize),
    Found(Box<Result<FaceSession, String>>),
    Sorted(u64, Result<Sorted, String>),
    Face(u64, usize, Option<image::RgbImage>),
    Writing(u64, u64),
    Written(Result<cs_app::facetags::FaceReport, String>),
}

pub struct People {
    pending: Option<PathBuf>,
    folder: String,
    /// "Young children in these photos": stricter grouping.
    young: bool,
    phase: Phase,
    progress: (usize, usize),
    session: Option<Arc<FaceSession>>,
    /// Changes with each search, so late face crops of an old one are dropped.
    gen_: u64,
    groups: Vec<Group>,
    /// Close calls: pairs of groups (by id) that may be the same person.
    questions: Vec<(u64, u64)>,
    next_id: u64,
    ticked: HashSet<usize>,
    tick_name: String,
    /// What the user said about pairs of faces, for the next sorting.
    said: Answers,
    /// Something was named or answered since the last sorting.
    changed: bool,
    sorting: bool,
    show_named: bool,
    /// Names are being written into the photos: done, total.
    writing: Option<(u64, u64)>,
    cancel: Arc<AtomicBool>,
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
            young: false,
            phase: Phase::Pick,
            progress: (0, 0),
            session: None,
            gen_: 0,
            groups: Vec::new(),
            questions: Vec::new(),
            next_id: 1,
            ticked: HashSet::new(),
            tick_name: String::new(),
            said: Answers::default(),
            changed: false,
            sorting: false,
            show_named: false,
            writing: None,
            cancel: Arc::default(),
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
    /// At work now, and how far (if that is known).
    pub fn work(&self) -> Option<Option<f32>> {
        if let Some((d, t)) = self.writing {
            return Some((t > 0).then(|| d as f32 / t as f32));
        }
        let (d, t) = self.progress;
        self.busy().then(|| (t > 0).then(|| d as f32 / t as f32))
    }
    pub fn busy(&self) -> bool {
        self.phase == Phase::Scanning || self.writing.is_some()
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
                "people.writing={:?} people.photos={} people.faces={} people.groups={} people.saved={} people.questions={} people.done={} people.ticked={} people.nameless={} people.sorting={}",
                self.writing,
                s.scan.photos,
                s.scan.faces.len(),
                self.groups.len(),
                self.groups.iter().filter(|g| g.saved.is_some()).count(),
                self.questions.len(),
                self.groups.iter().filter(|g| g.done).count(),
                self.ticked.len(),
                self.nameless(),
                self.sorting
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
        Group { id: self.next_id, faces, suggestion, name, saved: None, person: None, done: false }
    }

    /// Faces without a name.
    fn nameless(&self) -> usize {
        self.groups.iter().filter(|g| g.saved.is_none()).map(|g| g.faces.len()).sum()
    }

    fn named(&self) -> Named {
        self.groups
            .iter()
            .filter_map(|g| Some((g, g.person?)))
            .flat_map(|(g, p)| g.faces.iter().map(move |&f| (f, p)))
            .collect()
    }

    fn take_sorted(&mut self, r: Sorted) {
        let first = self.groups.len();
        for (f, sg) in r.groups.into_iter().zip(r.suggestions) {
            let g = self.group(f, sg);
            self.groups.push(g);
        }
        self.questions = r.maybe.iter().map(|m| (self.groups[first + m.0].id, self.groups[first + m.1].id)).collect();
        self.changed = false;
        self.sorting = false;
    }

    /// Leave out the faces that have a name, and group the others afresh with what is known now.
    fn sort_again(&mut self, data: &Path, ctx: &egui::Context) {
        let Some(s) = self.session.clone() else { return };
        let named = self.named();
        let mut done: Vec<Group> = Vec::new();
        for mut g in std::mem::take(&mut self.groups).into_iter().filter(|g| g.saved.is_some()) {
            g.done = true;
            match done.iter_mut().find(|d| d.person == g.person) {
                Some(d) => d.faces.extend(g.faces),
                None => done.push(g),
            }
        }
        self.groups = done;
        self.questions.clear();
        self.ticked.clear();
        self.notice = None;
        self.sorting = true;
        let (tx, ctx, data, said, n) = (self.tx.clone(), ctx.clone(), data.to_path_buf(), self.said.clone(), self.gen_);
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Sorted(n, s.sort_rest(&data, &named, &said)));
            ctx.request_repaint();
        });
    }

    fn start_scan(&mut self, data: &Path, years: HashMap<String, i16>, ctx: &egui::Context) {
        self.error = None;
        self.notice = None;
        self.phase = Phase::Scanning;
        self.progress = (0, 0);
        let young = self.young;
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
            let r = cs_app::people::find_faces(&data, &root, years, young, &progress);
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
                        self.ticked.clear();
                        self.said = Answers::default();
                        self.open.clear();
                        self.groups.clear();
                        for (id, name, faces) in s.named.clone() {
                            let mut g = self.group(faces, None);
                            (g.name, g.saved, g.person, g.done) = (name.clone(), Some(name), Some(id), true);
                            self.groups.push(g);
                        }
                        self.take_sorted(s.sorted.clone());
                        self.session = Some(Arc::new(s));
                        self.phase = Phase::Results;
                    }
                    Err(e) => {
                        self.error = Some(e);
                        self.phase = Phase::Pick;
                    }
                },
                Msg::Sorted(n, r) => {
                    if n == self.gen_ && self.sorting {
                        match r {
                            Ok(r) => self.take_sorted(r),
                            Err(e) => {
                                self.error = Some(e);
                                self.sorting = false;
                            }
                        }
                    }
                }
                Msg::Writing(d, t) => self.writing = Some((d, t)),
                Msg::Written(r) => {
                    self.writing = None;
                    match r {
                        Ok(r) => self.notice = Some(written(&r)),
                        Err(e) => self.error = Some(e),
                    }
                }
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
            g.suggestion.as_ref().map_or_else(|| name.clone(), |s| s.name.clone())
        } else {
            name.clone()
        };
        if g.saved.as_deref() == Some(who.as_str()) {
            return; // already remembered
        }
        match s.save_person(data, (!name.is_empty()).then_some(name.as_str()), person, &g.faces) {
            Ok(id) => {
                let n = g.faces.len();
                let g = &mut self.groups[gi];
                g.saved = Some(who.clone());
                g.name = who.clone();
                g.person = Some(id);
                for f in &g.faces {
                    self.ticked.remove(f);
                }
                self.changed = true;
                self.notice = Some(format!("{}  {} remembered as {who}.", icons::CHECK, plural(n, "face", "faces")));
                self.refresh_known(data);
            }
            Err(e) => self.error = Some(e),
        }
    }

    fn resuggest(&mut self, data: &Path, gi: usize) {
        let Some(s) = self.session.clone() else { return };
        let sg = s.suggest(data, &self.groups[gi].faces, &self.named());
        let g = &mut self.groups[gi];
        if g.name.is_empty()
            && let Some(x) = sg.as_ref().filter(|x| x.sure())
        {
            g.name = x.name.clone();
        }
        g.suggestion = sg;
    }

    /// These two sets of faces are different people (a few of each are enough to keep the groups apart).
    fn apart(&mut self, a: &[usize], b: &[usize]) {
        for &x in a.iter().take(12) {
            for &y in b.iter().take(12) {
                self.said.apart.push((x, y));
                self.said.together.retain(|&t| t != (x, y) && t != (y, x));
            }
        }
        self.changed = true;
    }

    /// The ticked faces leave their groups and become one group; returns its place. With `keep_name`, a group that
    /// joins one named person's group gets that name too.
    fn gather(&mut self, data: &Path, keep_name: bool) -> Option<usize> {
        let s = self.session.clone()?;
        let at = self.groups.iter().position(|g| g.faces.iter().any(|f| self.ticked.contains(f)))?;
        let (mut all, mut wrong) = (Vec::new(), Vec::new());
        let mut people: Vec<(i64, String)> = Vec::new();
        self.next_id += 1;
        let new = self.next_id;
        for gi in 0..self.groups.len() {
            let (out, stay): (Vec<usize>, Vec<usize>) =
                self.groups[gi].faces.iter().partition(|f| self.ticked.contains(f));
            if out.is_empty() {
                continue;
            }
            let id = self.groups[gi].id;
            if !stay.is_empty() {
                // Taken out of a group: somebody else than the ones that stay.
                self.apart(&out, &stay);
                self.questions.retain(|q| q.0 != id && q.1 != id);
                if self.groups[gi].saved.is_some() {
                    wrong.extend(&out);
                }
            } else {
                if let (Some(p), Some(n)) = (self.groups[gi].person, self.groups[gi].saved.clone())
                    && !people.iter().any(|x| x.0 == p)
                {
                    people.push((p, n));
                }
                for q in &mut self.questions {
                    q.0 = if q.0 == id { new } else { q.0 };
                    q.1 = if q.1 == id { new } else { q.1 };
                }
            }
            all.extend(out);
            self.groups[gi].faces = stay;
        }
        if !wrong.is_empty()
            && let Err(e) = s.unname(data, &wrong)
        {
            self.error = Some(e);
        }
        self.said.apart.retain(|(a, b)| !(all.contains(a) && all.contains(b)));
        self.said.together.extend(all.windows(2).map(|w| (w[0], w[1])));
        self.changed = true;
        self.ticked.clear();
        self.groups.retain(|g| !g.faces.is_empty());
        let at = at.min(self.groups.len());
        let one = if people.len() == 1 && wrong.is_empty() { people.pop() } else { None };
        self.groups.insert(
            at,
            Group {
                id: new,
                faces: all,
                suggestion: None,
                name: String::new(),
                saved: None,
                person: None,
                done: false,
            },
        );
        match one {
            Some((id, name)) if keep_name => {
                self.groups[at].name = name;
                self.save(data, at, Some(id));
            }
            _ => self.resuggest(data, at),
        }
        self.refresh_known(data);
        Some(at)
    }

    /// Remember the ticked faces, wherever they are, as this person.
    fn name_ticked(&mut self, data: &Path) {
        let name = self.tick_name.trim().to_string();
        if name.is_empty() {
            self.error = Some("Please type a name first.".into());
            return;
        }
        if let Some(gi) = self.gather(data, false) {
            self.groups[gi].name = name;
            self.save(data, gi, None);
            if self.groups[gi].saved.is_some() {
                self.tick_name.clear();
            }
        }
    }

    /// The photos with faces that have a name, and those names.
    fn to_write(&self) -> Vec<cs_app::facetags::Photo> {
        let Some(s) = &self.session else { return vec![] };
        let named = self.groups.iter().filter_map(|g| Some((g, g.saved.clone()?)));
        cs_app::facetags::photos(s, &named.flat_map(|(g, n)| g.faces.iter().map(move |&f| (f, n.clone()))).collect())
    }

    fn write_names(&mut self, photos: Vec<cs_app::facetags::Photo>, ctx: &egui::Context) {
        self.error = None;
        self.notice = None;
        self.writing = Some((0, photos.len() as u64));
        self.cancel.store(false, Ordering::Relaxed);
        let (tx, ctx, cancel) = (self.tx.clone(), ctx.clone(), self.cancel.clone());
        std::thread::spawn(move || {
            let r = cs_app::facetags::write(
                &photos,
                |p| {
                    let _ = tx.send(Msg::Writing(p.files_done, p.files_total));
                    ctx.request_repaint();
                },
                &cancel,
            );
            let _ = tx.send(Msg::Written(r));
            ctx.request_repaint();
        });
    }

    /// Drop questions that answered themselves: a group is gone, both have a name, or they share a photo.
    fn tidy_questions(&mut self) {
        let mut q = std::mem::take(&mut self.questions);
        let Some(s) = &self.session else { return };
        let find = |id: u64| self.groups.iter().find(|g| g.id == id);
        q.retain(|&(a, b)| {
            a != b
                && find(a).zip(find(b)).is_some_and(|(a, b)| {
                    !(a.saved.is_some() && b.saved.is_some()) && !s.share_a_photo(&a.faces, &b.faces)
                })
        });
        q.dedup();
        self.questions = q;
    }
}

/// What came of writing the names.
fn written(r: &cs_app::facetags::FaceReport) -> String {
    let mut t = format!("{}  Names written into {}.", icons::CHECK, plural(r.done, "photo", "photos"));
    if r.stopped {
        t += " Stopped before the rest.";
    }
    if r.unchanged > 0 {
        t += &format!(" {} them already.", plural(r.unchanged, "photo had", "photos had"));
    }
    if r.no_frame > 0 {
        t += &format!(" {} the names without frames around the faces.", plural(r.no_frame, "photo got", "photos got"));
    }
    if r.other_name > 0 {
        t += &format!(
            " {} another name in the photo already: left as it is.",
            plural(r.other_name, "face has", "faces have")
        );
    }
    if let Some((n, why)) = r.failed.first() {
        t += &format!(" {} not changed, for example {n}: {why}", plural(r.failed.len(), "photo was", "photos were"));
    }
    if r.done > 0 {
        t += " Ctrl+Z in the File browser takes the names out again.";
    }
    t
}

/// "Same person?" with a few faces of both groups, for the close calls.
fn close_calls(p: &mut People, ui: &mut egui::Ui, data: &Path, ctx: &egui::Context, s: &FaceSession) {
    p.tidy_questions();
    if p.questions.is_empty() {
        return;
    }
    let mut answer = None;
    card(ui, |ui| {
        ui.label(RichText::new(format!("Same person? ({})", p.questions.len())).font(bold(18.0)));
        ui.label(
            RichText::new(
                "ChronoSort is not certain about these. Children, brothers and sisters are easily mixed up, so you \
                 decide.",
            )
            .color(colors::muted()),
        );
        ui.add_space(6.0);
        for (n, (a, b)) in p.questions.clone().into_iter().take(3).enumerate() {
            let few = |id: u64| -> Vec<usize> {
                p.groups
                    .iter()
                    .find(|g| g.id == id)
                    .map(|g| g.faces.iter().take(4).copied().collect())
                    .unwrap_or_default()
            };
            let (left, right) = (few(a), few(b));
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                for i in left {
                    if face_button(p, ui, ctx, s, i, 76.0, None).1 {
                        reveal(p, s, i);
                    }
                }
                ui.label(RichText::new("and").color(colors::muted()));
                for i in right {
                    if face_button(p, ui, ctx, s, i, 76.0, None).1 {
                        reveal(p, s, i);
                    }
                }
                ui.add_space(10.0);
                if ui.button("Same person").clicked() {
                    answer = Some((n, true));
                }
                if ui.button("Different people").on_hover_text("Name both and ChronoSort will remember it").clicked() {
                    answer = Some((n, false));
                }
            });
            ui.add_space(4.0);
        }
    });
    ui.add_space(10.0);
    if let Some((n, same)) = answer {
        let (a, b) = p.questions.remove(n);
        let of = |id: u64| p.groups.iter().find(|g| g.id == id).map(|g| g.faces.clone()).unwrap_or_default();
        let (fa, fb) = (of(a), of(b));
        if same {
            let ticked = std::mem::replace(&mut p.ticked, fa.into_iter().chain(fb).collect());
            p.gather(data, true);
            p.ticked = ticked;
        } else {
            p.apart(&fa, &fb);
        }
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
            .color(colors::muted()),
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
            ui.label(RichText::new(n).color(colors::green()).strong());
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
    tick_bar(&mut p, &ctx, &data);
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
                        .stroke(Stroke::new(1.0, colors::cell_hover()))
                        .corner_radius(8.0)
                        .inner_margin(8.0)
                        .show(ui, |ui| {
                            ui.set_width(354.0);
                            ui.horizontal_top(|ui| {
                                let (r, _) = ui.allocate_exact_size(vec2(64.0, 64.0), Sense::hover());
                                ui.painter().circle_filled(r.center(), 32.0, colors::cell());
                                if let Some(t) = p.cover(data, k.id, ctx) {
                                    egui::Image::new((t.id(), vec2(64.0, 64.0))).corner_radius(32.0).paint_at(ui, r);
                                } else {
                                    ui.painter().text(
                                        r.center(),
                                        Align2::CENTER_CENTER,
                                        icons::PERSON,
                                        FontId::proportional(26.0),
                                        colors::muted(),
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
    ui.label(RichText::new(format!("{}{years}", plural(k.samples, "face", "faces"))).color(colors::muted()).small());
    ui.horizontal(|ui| {
        ui.label(RichText::new("Born").color(colors::muted()).small())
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
    if p.busy() {
        let (d, t) = p.progress;
        let note = if d > 0 { p.folder.trim() } else { "Loading the face recognition and listing the photos …" };
        let t = if d > 0 { t } else { 0 };
        crate::work::panel(
            ui,
            "people-scan",
            &crate::work::Job {
                tone: crate::work::Tone::People,
                title: "Looking for faces",
                note,
                done: d as u64,
                total: t as u64,
                unit: "photos",
            },
            false,
        );
        return;
    }
    card(ui, |ui| {
        ui.label(RichText::new("Folder with photos").font(bold(15.0)));
        let busy = p.busy();
        ui.add_enabled_ui(!busy, |ui| {
            crate::shell::folder_row(ui, "people-folder", &mut p.folder, "Folder with photos of people");
            ui.checkbox(&mut p.young, "There are young children (under 6) in these photos").on_hover_text(
                "Small children look very alike. ChronoSort is stricter then: fewer mix-ups, but the same child may \
                 be in several groups, and you get more “Same person?” questions.",
            );
        });
        ui.label(
            RichText::new(
                "Photos are only read here, not changed. Sub-folders are included. About 10 photos per second.",
            )
            .color(colors::muted())
            .small(),
        );
        ui.separator();
        ui.horizontal(|ui| {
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
    let count = |one: bool| p.groups.iter().filter(|g| !g.done && (g.faces.len() == 1) == one).count();
    let (multi_n, singles_n) = (count(false), count(true));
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
                    plural(multi_n, "group", "groups"),
                    plural(singles_n, "face", "faces")
                ))
                .color(colors::muted()),
            );
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
            let b = egui::Button::new(format!("{}  Another folder", icons::BACK));
            leave = ui.add_enabled(p.writing.is_none(), b).clicked();
        });
    });
    if leave {
        // Not in the middle of drawing the groups: the indexes above would point into an empty list.
        p.phase = Phase::Pick;
        p.groups.clear();
        p.ticked.clear();
        p.sorting = false;
        p.session = None;
        p.notice = None;
        return;
    }
    ui.label(
        RichText::new(
            "Tick the faces you recognise, in any groups, and name them all at once. Or type a name under a group that is \
             right as it is. Then sort the rest again: the named faces are left out, and ChronoSort knows more than \
             before. Double-click a face to see its photo in Explorer.",
        )
        .color(colors::muted()),
    );
    ui.add_space(8.0);
    if !progress(p, ui, data, ctx) {
        return;
    }
    let names: Vec<String> = p.known.iter().map(|k| k.name.clone()).collect();
    close_calls(p, ui, data, ctx, &s);
    let multi: Vec<usize> = (0..p.groups.len()).filter(|&i| !p.groups[i].done && p.groups[i].faces.len() > 1).collect();
    for gi in multi {
        if gi >= p.groups.len() {
            break;
        }
        group_card(p, ui, data, ctx, &s, gi, &names);
        ui.add_space(10.0);
    }
    // Merging or splitting above may have changed the list: take the single faces afresh.
    let singles: Vec<usize> =
        (0..p.groups.len()).filter(|&i| !p.groups[i].done && p.groups[i].faces.len() == 1).collect();
    if !singles.is_empty() {
        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("Faces seen only once ({})", singles.len())).strong());
                ui.label(
                    RichText::new("Tick faces of the same person to name them together, or name one on its own.")
                        .color(colors::muted())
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
    already_named(p, ui, data, ctx, &s, &names);
    if !p.ticked.is_empty() {
        ui.add_space(80.0); // room for the bar at the bottom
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

/// How far the naming is, and the next round. Returns false while the faces are being sorted.
fn progress(p: &mut People, ui: &mut egui::Ui, data: &Path, ctx: &egui::Context) -> bool {
    let left = p.nameless();
    let all: usize = p.groups.iter().map(|g| g.faces.len()).sum();
    let mut again = false;
    card(ui, |ui| {
        ui.horizontal(|ui| {
            if p.sorting {
                crate::work::wait(ui, crate::work::Tone::People, "Sorting the faces that have no name yet …");
                return;
            }
            ui.label(RichText::new(format!("{} of {all} faces have a name", all - left)).font(bold(15.0)));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                again = crate::shell::accent(ui, p.changed && left > 0, &format!("Sort the rest again ({left})"));
                if !p.changed && left > 0 {
                    ui.label(RichText::new("Name some faces first").color(colors::muted()).small());
                }
            });
        });
    });
    ui.add_space(10.0);
    if again {
        p.sort_again(data, ctx);
    }
    if let Some((d, t)) = p.writing {
        let stop = crate::work::panel(
            ui,
            "people-write",
            &crate::work::Job {
                tone: crate::work::Tone::People,
                title: "Writing the names into the photos",
                note: "A copy of each photo is kept first",
                done: d,
                total: t,
                unit: "photos",
            },
            true,
        );
        if stop {
            p.cancel.store(true, Ordering::Relaxed);
        }
        // Nothing can be renamed or grouped until this is done.
        return false;
    }
    if !p.sorting && left < all {
        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label("Other photo programs can show the names too, if they are written into the photos.");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(format!("{}  Write the names into the photos…", icons::PEOPLE)).clicked() {
                        p.ask = Some(Ask::Write(p.to_write()));
                    }
                });
            });
        });
        ui.add_space(10.0);
    }
    !p.sorting
}

/// The faces that are left out of the sorting because they have a name.
fn already_named(
    p: &mut People,
    ui: &mut egui::Ui,
    data: &Path,
    ctx: &egui::Context,
    s: &FaceSession,
    names: &[String],
) {
    let ids: Vec<u64> = p.groups.iter().filter(|g| g.done).map(|g| g.id).collect();
    if ids.is_empty() {
        return;
    }
    let faces: usize = p.groups.iter().filter(|g| g.done).map(|g| g.faces.len()).sum();
    ui.add_space(10.0);
    card(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!(
                    "Already named: {}, {}",
                    plural(ids.len(), "person", "people"),
                    plural(faces, "face", "faces")
                ))
                .strong(),
            );
            ui.label(
                RichText::new("A wrong face in here? Tick it and give it the right name.")
                    .color(colors::muted())
                    .small(),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button(if p.show_named { "Hide" } else { "Show" }).clicked() {
                    p.show_named = !p.show_named;
                }
            });
        });
    });
    if p.show_named {
        for id in ids {
            ui.add_space(10.0);
            if let Some(gi) = p.groups.iter().position(|g| g.id == id) {
                group_card(p, ui, data, ctx, s, gi, names);
            }
        }
    }
}

/// The bar at the bottom of the window while faces are ticked.
fn tick_bar(p: &mut People, ctx: &egui::Context, data: &Path) {
    if p.ticked.is_empty() || p.phase != Phase::Results || p.sorting || p.ask.is_some() {
        return;
    }
    let names: Vec<String> = p.known.iter().map(|k| k.name.clone()).collect();
    let (mut save, mut group, mut clear) = (false, false, false);
    egui::Area::new(egui::Id::unique("people-ticked")).anchor(Align2::CENTER_BOTTOM, vec2(0.0, -14.0)).show(
        ctx,
        |ui| {
            egui::Frame::new()
                .fill(colors::panel())
                .stroke(Stroke::new(1.5, colors::accent()))
                .corner_radius(10.0)
                .inner_margin(12.0)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("{} ticked", plural(p.ticked.len(), "face", "faces"))).strong());
                        let r = ui.add(
                            egui::TextEdit::singleline(&mut p.tick_name)
                                .hint_text("Who is this?")
                                .char_limit(60)
                                .desired_width(200.0),
                        );
                        save = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                        known_menu(ui, &mut p.tick_name, &names, ("tick-names", 0));
                        save |= crate::shell::accent(ui, !p.tick_name.trim().is_empty(), "Save name");
                        group = ui
                            .button("Make one group")
                            .on_hover_text("Take them out of their groups and put them together, without a name yet")
                            .clicked();
                        clear = ui.button("Untick").clicked();
                    });
                });
        },
    );
    if save {
        p.name_ticked(data);
    } else if group {
        p.gather(data, true);
    } else if clear {
        p.ticked.clear();
    }
}

/// A click ticks a face, a double-click shows its photo (and leaves the tick as it was).
fn pressed(p: &mut People, s: &FaceSession, i: usize, (click, double): (bool, bool)) {
    if click && !p.ticked.remove(&i) {
        p.ticked.insert(i);
    }
    if double {
        reveal(p, s, i);
    }
}

/// One face picture, with a tick box if it can be ticked; returns (clicked, double-clicked).
fn face_button(
    p: &mut People,
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    s: &FaceSession,
    i: usize,
    side: f32,
    tick: Option<bool>,
) -> (bool, bool) {
    let (r, resp) = ui.allocate_exact_size(vec2(side, side), Sense::click());
    ui.painter().rect_filled(r, 8.0, colors::cell());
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
            ui.painter().text(r.center(), Align2::CENTER_CENTER, "…", FontId::proportional(16.0), colors::muted());
        }
    }
    let on = tick == Some(true);
    let b = if on { Some(colors::accent()) } else { resp.hovered().then_some(colors::cell_hover()) };
    if let Some(c) = b {
        ui.painter().rect_stroke(r, 8.0, Stroke::new(3.0, c), StrokeKind::Inside);
    }
    if tick.is_some() {
        let t = egui::Rect::from_min_size(r.min + vec2(5.0, 5.0), vec2(18.0, 18.0));
        ui.painter().rect_filled(t, 4.0, if on { colors::accent() } else { Color32::from_black_alpha(130) });
        ui.painter().rect_stroke(t, 4.0, Stroke::new(1.5, Color32::WHITE), StrokeKind::Inside);
        if on {
            ui.painter().text(
                t.center(),
                Align2::CENTER_CENTER,
                icons::CHECK,
                FontId::proportional(13.0),
                colors::on_accent(),
            );
        }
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
    let stroke = if saved { colors::green() } else { colors::cell_hover() };
    egui::Frame::new()
        .fill(colors::panel())
        .stroke(Stroke::new(1.0, stroke))
        .corner_radius(10.0)
        .inner_margin(14.0)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let id = p.groups[gi].id;
            ui.horizontal_wrapped(|ui| {
                let g = &p.groups[gi];
                let mut all = g.faces.iter().all(|f| p.ticked.contains(f));
                let label = RichText::new(plural(g.faces.len(), "face", "faces")).strong();
                if ui.checkbox(&mut all, label).on_hover_text("Tick all faces of this group").changed() {
                    for f in &g.faces {
                        if all {
                            p.ticked.insert(*f);
                        } else {
                            p.ticked.remove(f);
                        }
                    }
                }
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
                        .color(colors::muted())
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
                            chip(ui, &format!("Looks like {} ({pct} % alike)", sg.name), colors::accent(), None);
                        } else {
                            chip(
                                ui,
                                &match &sg.rival {
                                    Some(r) => format!("{} or {r}? ({pct} % alike)", sg.name),
                                    None => format!("Might be {}? ({pct} % alike)", sg.name),
                                },
                                colors::muted(),
                                Some("Not certain: please check the faces before saying yes"),
                            );
                        }
                        if ui.small_button(format!("Yes, that's {}", sg.name)).clicked() {
                            yes = Some(sg.person_id);
                        }
                    }
                    if let Some(n) = &saved_name {
                        chip(ui, &format!("{}  {n}", icons::CHECK), colors::green(), None);
                    }
                });
            }
            if let Some(pid) = yes {
                p.save(data, gi, Some(pid));
            }
            ui.add_space(4.0);
            let faces = p.groups[gi].faces.clone();
            let all = p.open.contains(&id);
            let mut hit = None;
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Min).with_main_wrap(true), |ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                for &i in faces.iter().take(if all { usize::MAX } else { STRIP }) {
                    let on = p.ticked.contains(&i);
                    let r = face_button(p, ui, ctx, s, i, 76.0, Some(on));
                    if r.0 || r.1 {
                        hit = Some((i, r));
                    }
                }
                if !all
                    && faces.len() > STRIP
                    && ui.add_sized([76.0, 76.0], egui::Button::new(format!("+{} more", faces.len() - STRIP))).clicked()
                {
                    p.open.insert(id);
                }
            });
            if let Some((i, r)) = hit {
                pressed(p, s, i, r);
            }
            ui.add_space(6.0);
            let mut do_save = false;
            ui.horizontal(|ui| {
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
            if do_save {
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
    let on = p.ticked.contains(&i);
    let r = face_button(p, ui, ctx, s, i, 96.0, Some(on));
    pressed(p, s, i, r);
    let g = &mut p.groups[gi];
    if let Some(n) = &g.saved {
        chip(ui, &format!("{}  {n}", icons::CHECK), colors::green(), None);
        return;
    }
    if let Some(sg) = &g.suggestion {
        let maybe = if sg.sure() { "" } else { "maybe " };
        ui.label(RichText::new(format!("{maybe}{}?", sg.name)).color(colors::muted()).small())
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
        Ask::Write(photos) => (
            format!("Write the names into {}?", plural(photos.len(), "photo", "photos")),
            "Everyone who gets one of these photos can then read who is in it, also on the internet.\n\nThis changes \
             the photo files. A copy of each photo is kept first, and Ctrl+Z in the File browser takes the names out \
             again. Before sharing a photo: right-click it and choose “Remove the names of people”.\n\nThe names and the \
             frames around the faces are written in the standard way. Not every program shows the frames in the right \
             place on photos that were turned."
                .to_string(),
            "Write the names",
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
    if yes && matches!(p.ask, Some(Ask::Write(_))) {
        if let Some(Ask::Write(photos)) = p.ask.take() {
            p.write_names(photos, ui.ctx());
        }
    } else if yes {
        let r = match p.ask.take() {
            Some(Ask::ForgetAll) => {
                cs_app::people::forget_everyone(data).map(|_| "Everyone was forgotten.".to_string())
            }
            Some(Ask::Forget(id, name, _)) => {
                cs_app::people::forget(data, id).map(|_| format!("{name} was forgotten."))
            }
            Some(Ask::Merge(keep, kn, other, on)) => {
                p.merge_to.remove(&other);
                p.groups.iter_mut().filter(|g| g.person == Some(other)).for_each(|g| g.person = Some(keep));
                cs_app::people::merge(data, keep, other).map(|_| format!("{on} merged into {kn}."))
            }
            Some(Ask::Write(_)) | None => Ok(String::new()),
        };
        match r {
            Ok(n) => p.notice = Some(n),
            Err(e) => p.error = Some(e),
        }
        p.refresh_known(data);
        // Someone may be forgotten or merged: the groups on screen follow the library.
        let known: HashMap<i64, String> = p.known.iter().map(|k| (k.id, k.name.clone())).collect();
        for g in &mut p.groups {
            if let Some(id) = g.person {
                g.saved = known.get(&id).cloned();
                if g.saved.is_none() {
                    (g.person, g.done) = (None, false);
                }
            }
        }
    } else if no {
        p.ask = None;
    }
}
