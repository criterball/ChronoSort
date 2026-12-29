//! Sort into year folders, like the Tauri app's sort flow: 1 Folders → 2 Overview → 3 Check (uncertain dates,
//! with "Ask the AI") → 4 File names → 5 Final check → 6 Copy. Everything heavy runs on worker threads with
//! live progress; the screen keeps its state while other screens are visited, so a running copy goes on.
//! Check decisions are saved as they are made (per source folder) and picked up when the folder is analysed
//! again. Logic: `cs_app::sort` and `cs_app::vision`.
//!
//! Keys: Ctrl+Enter presses the step's main button · in the large preview ← / → previous / next, Enter
//! confirms the year (and goes on), Esc closes.

use crate::shell::{self, accent, bytes, card, chip, page, primary, stat};
use crate::{App, bold, colors, icons};
use cs_app::sort::{Analysis, PlanSummary, Restored};
use cs_app::vision::{DateResult, PresentPerson, Status};
use cs_model::{DateSource, Decision, ItemReport, MediaKind, TransferMode};
use egui::{Align2, Color32, FontId, Key, RichText, Sense, Stroke, vec2};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

const STEPS: [&str; 6] = ["Folders", "Overview", "Check", "File names", "Final check", "Sort"];

/// Naming choices: (title, explanation, pattern; None = the user's own).
const NAMING: [(&str, &str, Option<&str>); 7] = [
    ("Keep the original names", "Recommended. If two files share a name, the second gets _1 at the end.", Some("keep")),
    ("Date and time", "Named after when the photo was taken, to the second.", Some("datetime")),
    ("Date + original name", "Easy to sort by name and still recognisable.", Some("{year}-{month}-{day}_{original}")),
    ("Year-month + original name", "Groups a month together.", Some("{year}-{month}_{original}")),
    (
        "Folder name and number, where there is no date",
        "Photos and videos without a date of their own are named after their folder. The others keep their name.",
        Some("folder"),
    ),
    ("Folder name and number, for all", "Every file is named after its folder and numbered.", Some("folder-all")),
    ("My own pattern", "Build a name from the pieces below.", None),
];

const TOKENS: [(&str, &str); 7] = [
    ("{original}", "original name"),
    ("{year}", "year"),
    ("{month}", "month"),
    ("{day}", "day"),
    ("{hour}", "hour"),
    ("{minute}", "minute"),
    ("{second}", "second"),
];

/// Review cards shown at once (more with "Show more"), so a check of thousands stays fast.
const PAGE: usize = 120;

enum Msg {
    AnalyzeProgress(usize, usize),
    Analyzed(Box<Result<(Analysis, Restored), String>>),
    Planned(u64, Box<Result<(cs_plan::Plan, PlanSummary), String>>),
    RunProgress(usize, usize, u64),
    RunDone(Result<cs_exec::ExecReport, String>),
    Undone(Result<cs_exec::UndoReport, String>),
    AiStatus(Status),
    AiResult(DateResult),
    AiDone(Result<usize, String>),
}

#[derive(Clone)]
pub struct AiGuess {
    pub guess: Result<cs_vision::DateGuess, String>,
    pub people: Vec<PresentPerson>,
}

#[derive(PartialEq, Clone, Copy)]
enum AiPhase {
    Idle,
    Starting,
    Running,
    Done,
}

#[derive(PartialEq, Clone, Copy)]
enum ReviewFilter {
    Open,
    Done,
    All,
}

#[derive(PartialEq, Clone, Copy)]
enum PlanShow {
    All,
    Renamed,
    There,
}

pub struct SortFlow {
    pub step: usize,
    pub source: String,
    pub dest: String,
    pub moving: bool,
    /// Sort in place: files are only renamed inside the source folder.
    here: bool,
    /// In place: into year folders, or only new names.
    here_names_only: bool,
    drop_empty: bool,
    /// Earlier in-place sorting of this folder that can still be undone: (folder, files).
    earlier: (String, usize),
    naming_choice: usize,
    template: String,
    months: &'static str,
    analysis: Option<Arc<Analysis>>,
    resolutions: HashMap<String, i16>,
    ai: HashMap<String, AiGuess>,
    restored: String,
    plan: Option<(Arc<cs_plan::Plan>, PlanSummary)>,
    plan_gen: u64,
    planning: bool,
    error: Option<String>,
    analyzing: Option<(usize, usize)>,
    running: Option<(usize, usize, u64)>,
    report: Option<cs_exec::ExecReport>,
    undone: Option<cs_exec::UndoReport>,
    undoing: bool,
    confirm_undo: bool,
    // Check
    filter: ReviewFilter,
    year_text: HashMap<String, String>,
    group_year: HashMap<String, String>,
    shown: usize,
    lightbox: Option<(Vec<String>, usize, String)>,
    ai_phase: AiPhase,
    ai_done: (usize, usize),
    ai_error: Option<String>,
    save_due: Option<Instant>,
    show_errors: bool,
    // File names
    examples: Vec<Vec<(String, String)>>,
    custom: Result<Vec<(String, String)>, String>,
    checked: String,
    // Final check
    show: PlanShow,
    search: String,
    move_confirmed: bool,
    big: Option<(PathBuf, String)>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
}

impl Default for SortFlow {
    fn default() -> Self {
        let (tx, rx) = channel();
        Self {
            step: 0,
            source: String::new(),
            dest: String::new(),
            moving: false,
            here: false,
            here_names_only: false,
            drop_empty: false,
            earlier: (String::new(), 0),
            naming_choice: 0,
            template: "{year}-{month}-{day}_{original}".into(),
            months: "ask",
            analysis: None,
            resolutions: HashMap::new(),
            ai: HashMap::new(),
            restored: String::new(),
            plan: None,
            plan_gen: 0,
            planning: false,
            error: None,
            analyzing: None,
            running: None,
            report: None,
            undone: None,
            undoing: false,
            confirm_undo: false,
            filter: ReviewFilter::Open,
            year_text: HashMap::new(),
            group_year: HashMap::new(),
            shown: PAGE,
            lightbox: None,
            ai_phase: AiPhase::Idle,
            ai_done: (0, 0),
            ai_error: None,
            save_due: None,
            show_errors: false,
            examples: Vec::new(),
            custom: Ok(Vec::new()),
            checked: String::new(),
            show: PlanShow::All,
            search: String::new(),
            move_confirmed: false,
            big: None,
            tx,
            rx,
        }
    }
}

impl SortFlow {
    /// At work now, and how far (if that is known).
    pub fn work(&self) -> Option<Option<f32>> {
        let now = self.running.map(|r| (r.0, r.1)).or(self.analyzing);
        self.busy().then(|| now.and_then(|(d, t)| (t > 0).then(|| d as f32 / t as f32)))
    }
    pub fn busy(&self) -> bool {
        self.analyzing.is_some() || self.running.is_some() || self.undoing || self.planning
    }
    pub fn popup(&self) -> bool {
        self.lightbox.is_some() || self.big.is_some() || self.confirm_undo
    }
    pub fn in_progress(&self) -> bool {
        self.analysis.is_some() && self.report.is_none()
    }
    pub fn state_text(&self) -> Vec<String> {
        let mut v = vec![format!(
            "sort.step={} sort.busy={} sort.error={:?} sort.moving={}",
            self.step,
            self.busy(),
            self.error,
            self.moving
        )];
        if let Some(a) = &self.analysis {
            v.push(format!(
                "sort.total={} sort.review={} sort.confirmed={} sort.duplicates={} sort.junk={} sort.years={:?}",
                a.total,
                a.review.len(),
                self.resolutions.len(),
                a.duplicates,
                a.junk,
                a.auto_by_year
            ));
        }
        if let Some((_, p)) = &self.plan {
            v.push(format!(
                "sort.plan.ready={} sort.plan.files={} sort.plan.dups={} sort.plan.there={} sort.plan.unresolved={} \
                 sort.plan.renamed={}",
                p.ready, p.files, p.duplicates, p.already_in_destination, p.unresolved, p.renamed
            ));
        }
        if let Some(r) = &self.report {
            v.push(format!(
                "sort.copied={} sort.failed={} sort.trashed={} sort.dirs_removed={}",
                r.copied,
                r.failed.len(),
                r.trashed,
                r.dirs_removed
            ));
        }
        if let Some(u) = &self.undone {
            v.push(format!("sort.undone.removed={} sort.undone.restored={}", u.removed, u.restored));
        }
        v.push(format!("sort.naming={} sort.restored={:?}", self.naming(), self.restored));
        v.push(format!("sort.lightbox={}", self.lightbox.as_ref().map_or(-1, |l| l.1 as i64)));
        v
    }

    /// Years of the analysed photos when `root` is the analysed folder (People remembers them with each face).
    pub fn years_for(&self, root: &std::path::Path) -> HashMap<String, i16> {
        match &self.analysis {
            Some(a) if a.source == root => a
                .items
                .iter()
                .filter_map(|i| match i.decision {
                    Decision::Auto { year, .. } => Some((i.rel_path.clone(), year)),
                    _ => None,
                })
                .collect(),
            _ => HashMap::new(),
        }
    }

    /// Where the files end up.
    fn target(&self) -> &str {
        if self.here { self.source.trim() } else { self.dest.trim() }
    }
    fn place(&self) -> cs_plan::Place {
        match (self.here, self.here_names_only) {
            (false, _) => cs_plan::Place::Elsewhere,
            (true, false) => cs_plan::Place::YearsHere,
            (true, true) => cs_plan::Place::NamesOnly,
        }
    }

    fn naming(&self) -> String {
        NAMING[self.naming_choice].2.map(str::to_string).unwrap_or_else(|| self.template.clone())
    }

    /// Start again with this source folder (right-click a folder → Sort into year folders).
    pub fn start_with(&mut self, source: &std::path::Path) {
        self.reset();
        self.source = source.display().to_string();
    }

    fn reset(&mut self) {
        let old = std::mem::take(self);
        self.source = old.source;
        self.dest = old.dest;
        self.moving = old.moving;
        self.here = old.here;
        self.here_names_only = old.here_names_only;
        self.drop_empty = old.drop_empty;
        self.naming_choice = old.naming_choice;
        self.template = old.template;
    }

    // ---------------------------------------------------------------- work

    fn poll(&mut self, data: &std::path::Path, ctx: &egui::Context) {
        let msgs: Vec<Msg> = self.rx.try_iter().collect();
        for m in msgs {
            match m {
                Msg::AnalyzeProgress(d, t) => self.analyzing = Some((d, t)),
                Msg::Analyzed(r) => {
                    self.analyzing = None;
                    match *r {
                        Ok((a, restored)) => {
                            self.resolutions = restored.resolutions;
                            self.ai = restored
                                .ai
                                .into_iter()
                                .map(|(k, g)| (k, AiGuess { guess: Ok(g), people: vec![] }))
                                .collect();
                            self.restored = match restored.saved_at {
                                Some(t) if !self.resolutions.is_empty() || !self.ai.is_empty() => {
                                    let n = self.resolutions.len();
                                    let mut s = format!(
                                        "Your earlier check of this folder ({}) was picked up: {} you confirmed",
                                        when(t),
                                        plural(n, "year", "years")
                                    );
                                    if restored.dropped > 0 {
                                        s += &format!(
                                            "; {} no longer fit because the file changed or is gone",
                                            restored.dropped
                                        );
                                    }
                                    s + "."
                                }
                                _ => String::new(),
                            };
                            self.analysis = Some(Arc::new(a));
                            self.plan = None;
                            self.examples.clear();
                            self.checked.clear();
                            self.step = 1;
                        }
                        Err(e) => self.error = Some(e),
                    }
                }
                Msg::Planned(g, r) => {
                    if g == self.plan_gen {
                        self.planning = false;
                        match *r {
                            Ok((p, s)) => {
                                self.plan = Some((Arc::new(p), s));
                                self.error = None;
                            }
                            Err(e) => {
                                self.plan = None;
                                self.error = Some(e);
                            }
                        }
                    }
                }
                Msg::RunProgress(d, t, b) => self.running = Some((d, t, b)),
                Msg::RunDone(r) => {
                    self.running = None;
                    match r {
                        Ok(rep) => self.report = Some(rep),
                        Err(e) => self.error = Some(e),
                    }
                }
                Msg::Undone(r) => {
                    self.undoing = false;
                    self.earlier = (String::new(), 0);
                    match r {
                        Ok(u) => self.undone = Some(u),
                        Err(e) => self.error = Some(e),
                    }
                }
                Msg::AiStatus(s) => {
                    self.ai_phase = match s {
                        Status::Starting => AiPhase::Starting,
                        Status::Running => AiPhase::Running,
                    }
                }
                Msg::AiResult(r) => {
                    self.ai_done = (r.done, r.total);
                    self.ai.insert(r.rel, AiGuess { guess: r.guess, people: r.people });
                    self.save_due = Some(Instant::now());
                }
                Msg::AiDone(r) => {
                    self.ai_phase = if r.is_ok() { AiPhase::Done } else { AiPhase::Idle };
                    self.ai_error = r.err();
                }
            }
        }
        // Copying asks about documents too, sorting in place leaves them alone.
        if let Some(a) = self.analysis.as_mut().filter(|a| a.in_place != self.here) {
            Arc::make_mut(a).set_in_place(self.here);
            self.plan = None;
        }
        // Remember the decisions a moment after the last change.
        if let (Some(t), Some(a)) = (self.save_due, &self.analysis) {
            if t.elapsed() > Duration::from_millis(600) {
                self.save_due = None;
                let ai: HashMap<String, cs_vision::DateGuess> =
                    self.ai.iter().filter_map(|(k, g)| g.guess.as_ref().ok().map(|g| (k.clone(), g.clone()))).collect();
                let _ = cs_app::sort::save_review(data, a, &self.resolutions, &ai);
            } else {
                ctx.request_repaint_after(Duration::from_millis(650));
            }
        }
    }

    fn start_analyze(&mut self, data: &std::path::Path, ctx: &egui::Context) {
        self.error = None;
        self.analyzing = Some((0, 0));
        let (tx, ctx, src, data) =
            (self.tx.clone(), ctx.clone(), PathBuf::from(self.source.trim()), data.to_path_buf());
        std::thread::spawn(move || {
            let tx2 = tx.clone();
            let c2 = ctx.clone();
            let last = std::sync::Mutex::new(Instant::now() - Duration::from_secs(1));
            let progress = move |d: usize, t: usize| {
                // At most ~20 updates a second.
                if let Ok(mut l) = last.lock()
                    && (l.elapsed() > Duration::from_millis(50) || d == t)
                {
                    *l = Instant::now();
                    let _ = tx2.send(Msg::AnalyzeProgress(d, t));
                    c2.request_repaint();
                }
            };
            let r = cs_app::sort::analyze(&src, &progress).map(|a| {
                let restored = cs_app::sort::load_review(&data, &a);
                (a, restored)
            });
            let _ = tx.send(Msg::Analyzed(Box::new(r)));
            ctx.request_repaint();
        });
    }

    fn start_plan(&mut self, ctx: &egui::Context) {
        let Some(a) = self.analysis.clone() else { return };
        self.plan_gen += 1;
        self.planning = true;
        self.plan = None;
        self.error = None;
        let (tx, ctx, gen_) = (self.tx.clone(), ctx.clone(), self.plan_gen);
        let (dest, months, naming, res) =
            (PathBuf::from(self.target()), self.months, self.naming(), self.resolutions.clone());
        let place = self.place();
        std::thread::spawn(move || {
            let r = cs_app::sort::make_plan(&a, &dest, months, &naming, &res, place);
            let _ = tx.send(Msg::Planned(gen_, Box::new(r)));
            ctx.request_repaint();
        });
    }

    fn start_run(&mut self, ctx: &egui::Context) {
        let (Some(a), Some((plan, s))) = (self.analysis.clone(), self.plan.clone()) else { return };
        self.step = 5;
        self.report = None;
        self.undone = None;
        self.error = None;
        self.running = Some((0, s.files, 0));
        let (here, drop_empty) = (self.here, self.drop_empty);
        let mode = if self.moving { TransferMode::Move } else { TransferMode::Copy };
        let (tx, ctx, dest) = (self.tx.clone(), ctx.clone(), PathBuf::from(self.target()));
        std::thread::spawn(move || {
            let (tx2, c2) = (tx.clone(), ctx.clone());
            let last = std::sync::Mutex::new(Instant::now() - Duration::from_secs(1));
            let progress = cs_app::sort::progress_fn(move |d, t, b| {
                if let Ok(mut l) = last.lock()
                    && (l.elapsed() > Duration::from_millis(50) || d == t)
                {
                    *l = Instant::now();
                    let _ = tx2.send(Msg::RunProgress(d, t, b));
                    c2.request_repaint();
                }
            });
            let r = if here {
                cs_app::sort::run_in_place(&a.source, &plan, drop_empty, progress)
            } else {
                cs_app::sort::run(&a.source, &dest, &plan, mode, 4, progress)
            };
            let _ = tx.send(Msg::RunDone(r));
            ctx.request_repaint();
        });
    }

    fn start_undo(&mut self, ctx: &egui::Context) {
        self.undoing = true;
        let (tx, ctx, dest) = (self.tx.clone(), ctx.clone(), PathBuf::from(self.target()));
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Undone(cs_app::sort::undo(&dest)));
            ctx.request_repaint();
        });
    }

    fn ask_ai(&mut self, app_ask: &crate::ask::Ask, data: &std::path::Path, ctx: &egui::Context) {
        let Some(a) = self.analysis.clone() else { return };
        let jobs: Vec<(String, PathBuf, String)> = a
            .review_items()
            .filter(|it| self.open_for_ai(it))
            .filter_map(|it| Some((it.rel_path.clone(), a.abs(&it.rel_path)?, it.format.clone())))
            .collect();
        if jobs.is_empty() {
            return;
        }
        self.ai_phase = AiPhase::Starting;
        self.ai_done = (0, jobs.len());
        self.ai_error = None;
        let (tx, ctx, data, vision, running) =
            (self.tx.clone(), ctx.clone(), data.to_path_buf(), app_ask.vision.clone(), app_ask.running.clone());
        running.store(true, Ordering::Relaxed);
        std::thread::spawn(move || {
            let (t1, c1, t2, c2) = (tx.clone(), ctx.clone(), tx.clone(), ctx.clone());
            let r = vision.date_photos(
                &data,
                jobs,
                &move |s| {
                    let _ = t1.send(Msg::AiStatus(s));
                    c1.request_repaint();
                },
                &move |r| {
                    let _ = t2.send(Msg::AiResult(r));
                    c2.request_repaint();
                },
            );
            running.store(false, Ordering::Relaxed);
            let _ = tx.send(Msg::AiDone(r));
            ctx.request_repaint();
        });
    }

    fn open_for_ai(&self, it: &ItemReport) -> bool {
        it.kind == MediaKind::Image
            && !self.resolutions.contains_key(&it.rel_path)
            && !self.ai.get(&it.rel_path).is_some_and(|g| g.guess.is_ok())
    }

    // ---------------------------------------------------------------- Check helpers

    fn ai_guess(&self, it: &ItemReport) -> Option<&cs_vision::DateGuess> {
        self.ai.get(&it.rel_path)?.guess.as_ref().ok()
    }

    /// The date engine's suggestion first; the AI's estimate only when there is none.
    fn suggested(&self, it: &ItemReport) -> Option<i16> {
        match &it.decision {
            Decision::Review { suggested: Some(y), .. } => Some(*y),
            _ => self.ai_guess(it).map(|g| g.best_year as i16),
        }
    }

    fn set_year(&mut self, rel: &str, y: Option<i16>) {
        let max = cs_model::civil::civil_from_days(cs_app::now_unix().div_euclid(86_400)).0 as i16;
        match y.filter(|y| (1826..=max).contains(y)) {
            Some(y) => {
                self.resolutions.insert(rel.to_string(), y);
                self.year_text.insert(rel.to_string(), y.to_string());
            }
            None => {
                self.resolutions.remove(rel);
                self.year_text.remove(rel);
            }
        }
        self.save_due = Some(Instant::now());
    }

    /// One chip per (source, year): EXIF original + digitized usually say the same thing.
    fn evidence(&self, it: &ItemReport, max: usize) -> Vec<(String, Color32, String, bool)> {
        let mut out = Vec::new();
        if let Some(g) = self.ai.get(&it.rel_path) {
            for p in &g.people {
                out.push((
                    format!("{} (born {}) is in this photo: not before {}", p.name, p.born, p.born),
                    colors::accent(),
                    "Recognised from the people you named. A photo cannot be older than the people in it.".into(),
                    false,
                ));
            }
        }
        if let Some(g) = self.ai_guess(it) {
            if let Some(d) = &g.date_stamp {
                out.push((
                    format!("Printed date {d}"),
                    colors::text(),
                    "The AI read a date printed in the picture. Check it on the large preview.".into(),
                    false,
                ));
            }
            let range = if g.earliest_year == g.latest_year {
                String::new()
            } else {
                format!(" ({}–{})", g.earliest_year, g.latest_year)
            };
            out.push((
                format!("AI ≈ {}{range}", g.best_year),
                colors::amber(),
                format!("The local AI's estimate: {}", g.clues.join("; ")),
                false,
            ));
        }
        let mut seen = std::collections::HashSet::new();
        for e in &it.evidence {
            if matches!(e.source, DateSource::FsModified | DateSource::FsCreated) {
                continue;
            }
            let label = source_label(e.source);
            if !seen.insert(format!("{label}{}", e.date.year)) {
                continue;
            }
            let c = if e.weight >= 0.75 { colors::accent() } else { colors::text() };
            out.push((format!("{label} {}", e.date.year), c, e.note.clone(), e.weight <= 0.1));
        }
        out.truncate(max);
        out
    }
}

fn source_label(s: DateSource) -> &'static str {
    match s {
        DateSource::ExifOriginal | DateSource::ExifDigitized => "EXIF",
        DateSource::ExifModify => "EXIF edit date",
        DateSource::QuickTime => "Video",
        DateSource::XmpSidecar => "XMP",
        DateSource::TakeoutJson => "Takeout",
        DateSource::FileName => "File name",
        DateSource::FolderPath => "Folder",
        DateSource::AiDateStamp => "Printed date",
        DateSource::AiFaces => "Faces",
        DateSource::AiEra => "AI",
        DateSource::FsModified | DateSource::FsCreated => "File date",
        DateSource::User => "You",
    }
}

pub fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn when(t: i64) -> String {
    let (y, m, d) = cs_model::civil::civil_from_days(t.div_euclid(86_400));
    let s = t.rem_euclid(86_400);
    format!("{d:02}.{m:02}.{y} {:02}:{:02} UTC", s / 3600, s / 60 % 60)
}

fn name_of(rel: &str) -> &str {
    rel.rsplit('/').next().unwrap_or(rel)
}

fn folder_of(rel: &str) -> &str {
    rel.rsplit_once('/').map_or("(top folder)", |(f, _)| f)
}

// -------------------------------------------------------------------- drawing

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    let ctx = ui.ctx().clone();
    let mut s = std::mem::take(&mut app.sortflow);
    s.poll(&app.data_root, &ctx);
    steps_bar(&mut s, ui);
    match s.step {
        0 => setup(&mut s, app, ui),
        1 => overview(&mut s, app, ui),
        2 => review(&mut s, app, ui),
        3 => naming(&mut s, ui),
        4 => final_check(&mut s, app, ui),
        _ => run_view(&mut s, app, ui),
    }
    lightbox(&mut s, app, ui);
    big_view(&mut s, app, ui);
    undo_question(&mut s, ui);
    app.sortflow = s;
}

fn steps_bar(s: &mut SortFlow, ui: &mut egui::Ui) {
    let max = if s.step == 5 {
        5
    } else if s.analysis.is_some() {
        4
    } else {
        0
    };
    let locked = s.busy() || s.step == 5;
    egui::Frame::new().fill(colors::panel()).inner_margin(egui::Margin::symmetric(16, 8)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            let total: f32 = 6.0 * 140.0;
            ui.add_space(((ui.available_width() - total) / 2.0).max(0.0));
            for (i, label) in STEPS.iter().enumerate() {
                let done = i < s.step;
                let on = i == s.step;
                let num = if done { icons::CHECK.to_string() } else { (i + 1).to_string() };
                let c = if on {
                    colors::text()
                } else if done {
                    colors::green()
                } else {
                    colors::muted()
                };
                let enabled = i <= max && (!locked || i == s.step);
                let b = egui::Button::new(RichText::new(format!("{num}  {label}")).color(c).font(if on {
                    bold(15.0)
                } else {
                    FontId::proportional(15.0)
                }))
                .fill(if on { colors::cell() } else { Color32::TRANSPARENT })
                .frame(on);
                if ui.add_enabled(enabled, b).clicked() && !on {
                    s.step = i;
                    if i == 4 {
                        s.plan = None;
                    }
                }
                if i < 5 {
                    ui.label(RichText::new("—").color(colors::cell_hover()));
                }
            }
        });
    });
}

fn problem(ui: &mut egui::Ui, text: &str) {
    egui::Frame::new().fill(colors::RED.gamma_multiply(0.2)).corner_radius(6.0).inner_margin(10.0).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(text).color(colors::red_text()));
    });
}

fn heading(ui: &mut egui::Ui, title: &str, sub: &str) {
    ui.label(RichText::new(title).font(bold(26.0)));
    if !sub.is_empty() {
        ui.label(RichText::new(sub).color(colors::muted()));
    }
    ui.add_space(12.0);
}

fn setup(s: &mut SortFlow, app: &mut App, ui: &mut egui::Ui) {
    let ctx = ui.ctx().clone();
    page(ui, "sort-setup", 820.0, |ui| {
        heading(
            ui,
            "Choose your folders",
            "ChronoSort reads dates from EXIF, video data, sidecars, file and folder names, and asks you when it is \
             unsure. Your originals are never changed in copy mode.",
        );
        if let Some((d, t)) = s.analyzing {
            let note = format!("{}. Only reading, nothing is written yet.", s.source.trim());
            crate::work::panel(
                ui,
                "sort-look",
                &crate::work::Job {
                    tone: crate::work::Tone::Sort,
                    title: "Looking at your photos",
                    note: &note,
                    done: d as u64,
                    total: t as u64,
                    unit: "files",
                },
                false,
            );
            return;
        }
        card(ui, |ui| {
            ui.label(RichText::new("1. Where are your photos now?").font(bold(15.0)));
            shell::folder_row(ui, "sort-src", &mut s.source, "Folder with your photos");
            ui.add_space(14.0);
            ui.label(RichText::new("2. Copy, move, or sort in place?").font(bold(15.0)));
            for (mv, here, title, text) in [
                (false, false, "Copy", "Originals stay exactly as they are (recommended)"),
                (true, false, "Move", "Originals go to the Recycle Bin only after a verified copy"),
                (false, true, "Sort in place", "Files stay in this folder and are only renamed: quick, no extra room"),
            ] {
                let on = s.moving == mv && s.here == here;
                let mut dot = false;
                let r = egui::Frame::new()
                    .stroke(Stroke::new(1.0, if on { colors::accent() } else { colors::cell_hover() }))
                    .fill(if on { colors::accent().gamma_multiply(0.15) } else { Color32::TRANSPARENT })
                    .corner_radius(6.0)
                    .inner_margin(10.0)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            dot = ui.radio(on, "").clicked();
                            ui.add_sized([110.0, 20.0], egui::Label::new(RichText::new(title).font(bold(15.0))));
                            ui.label(RichText::new(text).color(colors::muted()));
                        });
                    })
                    .response
                    .interact(Sense::click());
                if r.clicked() || dot {
                    s.moving = mv;
                    s.here = here;
                }
                ui.add_space(4.0);
            }
            ui.add_space(10.0);
            let mut unfit = None;
            if s.here {
                ui.label(RichText::new("3. What should happen in this folder?").font(bold(15.0)));
                ui.radio_value(
                    &mut s.here_names_only,
                    false,
                    "Sort everything into year folders (2005, 2006 …) made here",
                );
                ui.radio_value(&mut s.here_names_only, true, "Only give new names; every file stays in its folder");
                ui.add_space(4.0);
                ui.add_enabled(
                    !s.here_names_only,
                    egui::Checkbox::new(&mut s.drop_empty, "Remove folders that are empty afterwards"),
                )
                .on_hover_text("Only folders this sorting emptied. Undo makes them again.");
                ui.label(
                    RichText::new(
                        "Nothing is copied, replaced or thrown away. You see every new name before it starts, and Undo \
                         puts everything back where it was.",
                    )
                    .color(colors::muted())
                    .small(),
                );
                if !s.source.trim().is_empty() {
                    unfit = cs_app::sort::in_place_problem(std::path::Path::new(s.source.trim()));
                }
            } else {
                ui.label(RichText::new("3. Where should the sorted copy go?").font(bold(15.0)));
                shell::folder_row(ui, "sort-dst", &mut s.dest, "Where the sorted copy goes");
                ui.label(
                    RichText::new(
                        "Year folders like 2005 are created here. Running again later only adds what is new.",
                    )
                    .color(colors::muted())
                    .small(),
                );
            }
            if s.here && !s.undoing && s.running.is_none() {
                let src = s.source.trim().to_string();
                if s.earlier.0 != src {
                    let n =
                        if src.is_empty() { 0 } else { cs_app::sort::undoable_in_place(std::path::Path::new(&src)) };
                    s.earlier = (src, n);
                }
            }
            if s.here && s.earlier.1 > 0 {
                ui.add_space(8.0);
                card(ui, |ui| {
                    ui.horizontal(|ui| {
                        let n = plural(s.earlier.1, "file was", "files were");
                        ui.label(format!("This folder was sorted in place before: {n} renamed."));
                        if ui.button("Undo that sorting…").clicked() {
                            s.confirm_undo = true;
                        }
                    });
                });
            }
            if s.undoing {
                crate::work::wait(ui, crate::work::Tone::Sort, "Undoing …");
            }
            if s.here
                && let Some(u) = &s.undone
            {
                undone_card(ui, u, true);
            }
            if s.moving && !s.source.trim().is_empty() {
                unfit = cs_app::sort::move_problem(std::path::Path::new(s.source.trim()), 0);
            }
            if let Some(e) = &unfit {
                problem(ui, e);
            }
            let nested = !s.here && cs_app::sort::same_or_nested(&s.source, &s.dest);
            if nested {
                problem(ui, "The destination must not be inside the source folder (or the other way round).");
            }
            if let Some(e) = &s.error {
                problem(ui, e);
            }
            ui.separator();
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("This step only reads your files. Nothing is written yet.").color(colors::muted()),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let ready = !s.source.trim().is_empty()
                        && !s.target().is_empty()
                        && unfit.is_none()
                        && !nested
                        && s.analyzing.is_none()
                        && std::path::Path::new(s.source.trim()).is_dir();
                    if primary(ui, ready, &format!("Look at my photos {}", icons::CHEVRON_RIGHT)) {
                        s.start_analyze(&app.data_root, &ctx);
                    }
                });
            });
        });
    });
}

fn overview(s: &mut SortFlow, app: &mut App, ui: &mut egui::Ui) {
    let Some(a) = s.analysis.clone() else { return };
    page(ui, "sort-overview", 1000.0, |ui| {
        heading(ui, "Here is what we found", &a.source.display().to_string());
        let auto: usize = a.auto_by_year.values().sum();
        let w = (ui.available_width() - 36.0) / 4.0;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            stat(ui, w, &a.total.to_string(), "files found", "photos, videos and sidecars", colors::text());
            stat(ui, w, &auto.to_string(), "dated with confidence", "sorted automatically", colors::green());
            let c = if a.review.is_empty() { colors::text() } else { colors::amber() };
            stat(ui, w, &a.review.len().to_string(), "need your check", "the date is uncertain", c);
            let note = if s.here { "sorted like the others" } else { "copied only once" };
            stat(ui, w, &a.duplicates.to_string(), "exact duplicates", note, colors::text());
        });
        ui.add_space(14.0);
        if !a.auto_by_year.is_empty() {
            card(ui, |ui| year_chart(ui, &a.auto_by_year));
            ui.add_space(12.0);
        }
        ui.horizontal_wrapped(|ui| {
            chip(
                ui,
                &format!("{} skipped (thumbs.db, .DS_Store …)", plural(a.junk, "system file", "system files")),
                colors::muted(),
                None,
            );
            if !a.errors.is_empty() {
                let t = format!(
                    "{} {}",
                    plural(a.errors.len(), "file could not be read", "files could not be read"),
                    if s.show_errors { icons::CHEVRON_UP } else { icons::CHEVRON_DOWN }
                );
                if ui.add(egui::Button::new(RichText::new(t).color(colors::red_text())).frame(false)).clicked() {
                    s.show_errors = !s.show_errors;
                }
            }
        });
        if s.show_errors {
            card(ui, |ui| {
                egui::ScrollArea::vertical().max_height(200.0).show(ui, |ui| {
                    for e in &a.errors {
                        ui.label(RichText::new(e).monospace().small());
                    }
                });
            });
        }
        let from_folders: Vec<(String, i16)> =
            cs_app::sort::years_from_folders(&a).into_iter().filter(|(r, _)| !s.resolutions.contains_key(r)).collect();
        if !from_folders.is_empty() {
            ui.add_space(10.0);
            card(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(icons::FOLDER).size(26.0).color(colors::folder()));
                    ui.vertical(|ui| {
                        ui.set_width((ui.available_width() - 250.0).max(200.0));
                        let n = plural(from_folders.len(), "file has", "files have");
                        ui.label(
                            RichText::new(format!("{n} no sure date, but the folder tells the year")).font(bold(15.0)),
                        );
                        let (r, y) = &from_folders[0];
                        ui.label(
                            RichText::new(format!(
                                "For example “{}”: {y}. Nothing in these files says otherwise.",
                                folder_of(r)
                            ))
                            .color(colors::muted()),
                        );
                    });
                    if shell::accent(ui, true, "Use the folders' years") {
                        for (r, y) in &from_folders {
                            s.set_year(r, Some(*y));
                        }
                    }
                });
            });
        }
        let open = a.review_items().filter(|i| !s.resolutions.contains_key(&i.rel_path)).count();
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            let next = if open == 0 && !a.review.is_empty() {
                "Every file has a year now.".to_string()
            } else if a.review.is_empty() {
                "Every file has a reliable date.".to_string()
            } else {
                format!("Next: look at the {} with an uncertain date.", plural(open, "file", "files"))
            };
            ui.label(RichText::new(next).color(colors::muted()));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let label = if open == 0 {
                    format!("Continue to file names {}", icons::CHEVRON_RIGHT)
                } else {
                    format!("Check {} {}", plural(open, "file", "files"), icons::CHEVRON_RIGHT)
                };
                if primary(ui, true, &label) {
                    s.step = if open == 0 { 3 } else { 2 };
                }
                if ui
                    .button(format!("{}  Find the faces in these photos", icons::FACE))
                    .on_hover_text("Opens People and looks for faces in this folder; the photos' years are remembered with each face")
                    .clicked()
                {
                    app.people.find_in(a.source.clone());
                    app.go(crate::shell::Screen::People);
                }
                if ui.button(format!("{}  Folders", icons::BACK)).clicked() {
                    s.step = 0;
                }
            });
        });
    });
}

fn year_chart(ui: &mut egui::Ui, years: &BTreeMap<i16, usize>) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("Photos and videos per year").font(bold(16.0)));
        if let (Some(a), Some(b)) = (years.keys().next(), years.keys().next_back()) {
            ui.label(RichText::new(format!("{a} – {b}")).color(colors::muted()));
        }
    });
    let max = years.values().copied().max().unwrap_or(1).max(1) as f32;
    egui::ScrollArea::horizontal().id_salt("years").show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            for (y, n) in years {
                let (r, resp) = ui.allocate_exact_size(vec2(36.0, 150.0), Sense::hover());
                let h = 6.0 + 110.0 * *n as f32 / max;
                let bar =
                    egui::Rect::from_min_size(egui::pos2(r.center().x - 11.0, r.bottom() - 18.0 - h), vec2(22.0, h));
                let p = ui.painter();
                p.rect_filled(bar, 3.0, colors::accent().gamma_multiply(0.85));
                p.text(
                    bar.center_top() - vec2(0.0, 2.0),
                    Align2::CENTER_BOTTOM,
                    n.to_string(),
                    FontId::proportional(11.0),
                    colors::muted(),
                );
                p.text(
                    r.center_bottom(),
                    Align2::CENTER_BOTTOM,
                    y.to_string(),
                    FontId::proportional(11.5),
                    colors::muted(),
                );
                resp.on_hover_text(format!("{} in {y}", plural(*n, "file", "files")));
            }
        });
    });
}

fn review(s: &mut SortFlow, app: &mut App, ui: &mut egui::Ui) {
    let Some(a) = s.analysis.clone() else { return };
    let ctx = ui.ctx().clone();
    let total = a.review.len();
    let confirmed = a.review_items().filter(|it| s.resolutions.contains_key(&it.rel_path)).count();
    let visible = |s: &SortFlow, it: &ItemReport| match s.filter {
        ReviewFilter::All => true,
        ReviewFilter::Open => !s.resolutions.contains_key(&it.rel_path),
        ReviewFilter::Done => s.resolutions.contains_key(&it.rel_path),
    };
    // Grouped by source folder: one decision often fits a whole box of scans.
    let mut groups: Vec<(String, Vec<&ItemReport>)> = Vec::new();
    for it in a.review_items() {
        let f = folder_of(&it.rel_path);
        match groups.iter_mut().find(|g| g.0 == f) {
            Some(g) => g.1.push(it),
            None => groups.push((f.to_string(), vec![it])),
        }
    }
    page(ui, "sort-review", 1240.0, |ui| {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    RichText::new(format!("Check {} uncertain {}", total, if total == 1 { "file" } else { "files" }))
                        .font(bold(26.0)),
                );
                ui.label(
                    RichText::new(if s.here {
                        "Confirm a year, or leave a file open: open files stay where they are."
                    } else {
                        "Confirm a year, or leave a file open: open files are not copied this time."
                    })
                    .color(colors::muted()),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if primary(ui, !s.busy(), &format!("Continue to file names {}", icons::CHEVRON_RIGHT)) {
                    s.step = 3;
                }
                if ui.button(format!("{}  Overview", icons::BACK)).clicked() {
                    s.step = 1;
                }
                ui.add_space(10.0);
                for (f, label) in [
                    (ReviewFilter::All, "All".to_string()),
                    (ReviewFilter::Done, format!("Confirmed {confirmed}")),
                    (ReviewFilter::Open, format!("Open {}", total - confirmed)),
                ] {
                    if ui.selectable_label(s.filter == f, label).clicked() {
                        s.filter = f;
                        s.shown = PAGE;
                    }
                }
            });
        });
        ui.add_space(8.0);
        if !s.restored.is_empty() {
            ui.label(RichText::new(format!("{}  {}", icons::CHECK, s.restored)).color(colors::green()));
            ui.add_space(6.0);
        }
        if total > 0 {
            ai_bar(s, app, ui, &ctx);
            ui.add_space(12.0);
        } else {
            card(ui, |ui| {
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new("Nothing to check").font(bold(20.0)));
                    ui.label(RichText::new("Every file has a reliable date.").color(colors::muted()));
                });
            });
        }
        let mut budget = s.shown;
        let mut hidden = 0usize;
        let mut open_lightbox: Option<String> = None;
        // Small groups (up to 3 files) sit side by side; bigger ones take the whole width.
        let mut blocks: Vec<(String, Vec<&ItemReport>, Vec<&ItemReport>)> = Vec::new();
        for (folder, items) in &groups {
            let vis: Vec<&ItemReport> = items.iter().copied().filter(|it| visible(s, it)).collect();
            if vis.is_empty() {
                continue;
            }
            if budget == 0 {
                hidden += vis.len();
                continue;
            }
            let used = vis.len().min(budget);
            hidden += vis.len() - used;
            budget -= used;
            blocks.push((folder.clone(), items.clone(), vis.into_iter().take(used).collect()));
        }
        let mut k = 0;
        while k < blocks.len() {
            if blocks[k].2.len() > 3 {
                let (folder, items, vis) = &blocks[k];
                if let Some(r) = group_block(s, app, ui, &a, folder, items, vis, ui.available_width()) {
                    open_lightbox = Some(r);
                }
                ui.add_space(18.0);
                k += 1;
                continue;
            }
            let start = k;
            while k < blocks.len() && blocks[k].2.len() <= 3 {
                k += 1;
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Min).with_main_wrap(true), |ui| {
                ui.spacing_mut().item_spacing = vec2(22.0, 18.0);
                for (folder, items, vis) in &blocks[start..k] {
                    let w = vis.len() as f32 * 270.0; // card 250 + border + 14 spacing: room so the cards never wrap early
                    ui.allocate_ui_with_layout(vec2(w, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                        if let Some(r) = group_block(s, app, ui, &a, folder, items, vis, w) {
                            open_lightbox = Some(r);
                        }
                    });
                }
            });
            ui.add_space(18.0);
        }
        if hidden > 0 && ui.button(format!("Show {} more", hidden.min(PAGE))).clicked() {
            s.shown += PAGE;
        }
        if let Some(rel) = open_lightbox {
            // The list is frozen when the preview opens, so confirming a file (which hides it from "Open")
            // does not change what ← / → step through.
            let list: Vec<String> = groups
                .iter()
                .flat_map(|(_, items)| items.iter().filter(|it| visible(s, it)).map(|it| it.rel_path.clone()))
                .collect();
            let i = list.iter().position(|r| *r == rel).unwrap_or(0);
            let year = s.resolutions.get(&rel).map(|y| y.to_string()).unwrap_or_default();
            s.lightbox = Some((list, i, year));
        }
    });
}

/// One source folder: its header (accept the suggestions / one year for all) and its cards. Returns the file
/// whose picture was clicked.
#[allow(clippy::too_many_arguments)]
fn group_block(
    s: &mut SortFlow,
    app: &mut App,
    ui: &mut egui::Ui,
    a: &Analysis,
    folder: &str,
    items: &[&ItemReport],
    vis: &[&ItemReport],
    w: f32,
) -> Option<String> {
    let mut open = None;
    ui.set_width(w);
    ui.horizontal(|ui| {
        ui.set_width(w);
        ui.add(egui::Label::new(RichText::new(folder).monospace().strong()).truncate()).on_hover_text(folder);
        ui.label(RichText::new(plural(items.len(), "file", "files")).color(colors::muted()));
        if items.len() > 1 {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let txt = s.group_year.entry(folder.to_string()).or_default();
                let year: Option<i16> = txt.trim().parse().ok();
                let mut set = ui.add_enabled(year.is_some(), egui::Button::new("Set all").small()).clicked();
                let r = ui.add(egui::TextEdit::singleline(txt).hint_text("Year").desired_width(56.0));
                set |= r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) && year.is_some();
                let mut counts: HashMap<i16, usize> = HashMap::new();
                for it in items {
                    if let Some(y) = s.suggested(it) {
                        *counts.entry(y).or_default() += 1;
                    }
                }
                let common = counts.into_iter().max_by_key(|(y, n)| (*n, *y)).map(|(y, _)| y);
                let mut accept = false;
                if let Some(c) = common {
                    accept = ui
                        .small_button(format!("{}  {c}", icons::CHECK))
                        .on_hover_text(format!("Accept the suggestions ({c}) for this folder"))
                        .clicked();
                }
                if set || accept {
                    for it in items {
                        let y = if set { year } else { s.suggested(it) };
                        if y.is_some() {
                            s.set_year(&it.rel_path, y);
                        }
                    }
                }
            });
        }
    });
    ui.add_space(4.0);
    ui.with_layout(egui::Layout::left_to_right(egui::Align::Min).with_main_wrap(true), |ui| {
        ui.spacing_mut().item_spacing = vec2(14.0, 14.0);
        for it in vis {
            if review_card(s, app, ui, a, it) {
                open = Some(it.rel_path.clone());
            }
        }
    });
    open
}

fn ai_bar(s: &mut SortFlow, app: &mut App, ui: &mut egui::Ui, ctx: &egui::Context) {
    let a = s.analysis.clone();
    let open = a.as_ref().map_or(0, |a| a.review_items().filter(|it| s.open_for_ai(it)).count());
    card(ui, |ui| {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.set_width(ui.available_width() - 260.0);
                ui.label(RichText::new("Not sure? Ask the AI.").font(bold(15.0)));
                ui.label(
                    RichText::new(
                        "The AI on this PC looks at each open photo (a printed date, the kind of print, clothes, cars …) \
                         and suggests a year. Your photos never leave this PC. You still decide.",
                    )
                    .color(colors::muted()),
                );
                match s.ai_phase {
                    AiPhase::Starting => {
                        let note = "Starting the AI (loading the model into memory), this can take up to a minute";
                        crate::work::strip(ui, "sort-ai", &crate::work::Job { tone: crate::work::Tone::Ai, title: "", note, done: 0, total: 0, unit: "photos" });
                    }
                    AiPhase::Running => {
                        let (d, t) = s.ai_done;
                        crate::work::strip(ui, "sort-ai", &crate::work::Job { tone: crate::work::Tone::Ai, title: "", note: "The AI is looking", done: d as u64, total: t as u64, unit: "photos" });
                    }
                    AiPhase::Done => {
                        ui.label(
                            RichText::new(format!("{}  Done. The AI's years are shown as “AI ≈” on each photo.", icons::CHECK))
                                .color(colors::green()),
                        );
                    }
                    AiPhase::Idle => {}
                }
                if let Some(e) = &s.ai_error {
                    problem(ui, e);
                }
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if matches!(s.ai_phase, AiPhase::Starting | AiPhase::Running) {
                    if ui.button(format!("{}  Stop", icons::STOP)).clicked() {
                        app.ask.vision.cancel.store(true, Ordering::Relaxed);
                    }
                } else {
                    if s.ai_phase == AiPhase::Done
                        && ui.small_button("Turn the AI off").on_hover_text("Frees the graphics memory the AI uses").clicked()
                    {
                        app.ask.turn_off();
                        s.ai_phase = AiPhase::Idle;
                    }
                    let label = format!("Ask the AI ({})", plural(open, "photo", "photos"));
                    if accent(ui, open > 0 && !app.ask.busy(), &label) {
                        s.ask_ai(&app.ask, &app.data_root, ctx);
                    }
                }
            });
        });
    });
}

/// One uncertain file; true when its picture was clicked (open the large preview).
fn review_card(s: &mut SortFlow, app: &mut App, ui: &mut egui::Ui, a: &Analysis, it: &ItemReport) -> bool {
    let done = s.resolutions.get(&it.rel_path).copied();
    let mut open = false;
    let stroke = if done.is_some() { colors::green() } else { colors::cell_hover() };
    ui.allocate_ui_with_layout(vec2(250.0, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
        egui::Frame::new().fill(colors::panel()).stroke(Stroke::new(1.5, stroke)).corner_radius(10.0).show(ui, |ui| {
            ui.set_width(250.0);
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            let (rect, r) = ui.allocate_exact_size(vec2(250.0, 170.0), Sense::click());
            ui.painter().rect_filled(rect, egui::CornerRadius { nw: 10, ne: 10, sw: 0, se: 0 }, colors::cell());
            let shown =
                a.abs(&it.rel_path).is_some_and(|p| shell::thumb(app, ui, &p, cs_thumb::DEFAULT_SIZE, rect, true));
            if !shown {
                let t = if it.kind == MediaKind::Video {
                    format!("{}  video", icons::PLAY)
                } else {
                    it.format.to_uppercase()
                };
                ui.painter().text(rect.center(), Align2::CENTER_CENTER, t, FontId::proportional(15.0), colors::muted());
            } else if it.kind == MediaKind::Video {
                ui.painter().circle_filled(rect.center(), 22.0, Color32::from_black_alpha(140));
                ui.painter().text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    icons::PLAY,
                    FontId::proportional(18.0),
                    Color32::WHITE,
                );
            }
            if it.flags.iter().any(|f| f.starts_with("damaged")) {
                let b = egui::Rect::from_min_size(rect.min + vec2(8.0, 8.0), vec2(70.0, 20.0));
                ui.painter().rect_filled(b, 8.0, colors::RED);
                ui.painter().text(
                    b.center(),
                    Align2::CENTER_CENTER,
                    "damaged",
                    FontId::proportional(12.0),
                    Color32::WHITE,
                );
            }
            if r.hovered() {
                let z = egui::Rect::from_min_size(rect.right_bottom() - vec2(38.0, 38.0), vec2(30.0, 30.0));
                ui.painter().rect_filled(z, 8.0, Color32::from_black_alpha(140));
                ui.painter().text(
                    z.center(),
                    Align2::CENTER_CENTER,
                    icons::FULLSCREEN,
                    FontId::proportional(16.0),
                    Color32::WHITE,
                );
            }
            open = r.on_hover_text("Show large (click)").on_hover_cursor(egui::CursorIcon::ZoomIn).clicked();
            egui::Frame::new().inner_margin(egui::Margin { left: 12, right: 12, top: 4, bottom: 12 }).show(ui, |ui| {
                ui.add(egui::Label::new(RichText::new(name_of(&it.rel_path)).strong()).truncate())
                    .on_hover_text(&it.rel_path);
                if let Decision::Review { reason, .. } = &it.decision {
                    ui.add(egui::Label::new(RichText::new(reason).color(colors::muted()).small()).wrap());
                }
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
                    for (label, c, note, distrusted) in s.evidence(it, 4) {
                        let c = if distrusted { colors::muted() } else { c };
                        let label = if distrusted { format!("{label} (not trusted)") } else { label };
                        chip(ui, &label, c, Some(&note));
                    }
                });
                year_row(s, ui, it, done);
            });
        });
    });
    open
}

fn year_row(s: &mut SortFlow, ui: &mut egui::Ui, it: &ItemReport, done: Option<i16>) {
    let sug = s.suggested(it);
    ui.horizontal(|ui| {
        let txt =
            s.year_text.entry(it.rel_path.clone()).or_insert_with(|| done.map(|y| y.to_string()).unwrap_or_default());
        let hint = sug.map(|y| y.to_string()).unwrap_or_else(|| "Year".into());
        let r =
            ui.add(egui::TextEdit::singleline(txt).hint_text(hint).desired_width(64.0).id_salt(("year", &it.rel_path)));
        let typed: Option<i16> = txt.trim().parse().ok();
        if r.lost_focus() {
            let y = if ui.input(|i| i.key_pressed(Key::Enter)) { typed.or(sug) } else { typed };
            if y != done && (y.is_some() || txt.trim().is_empty()) {
                s.set_year(&it.rel_path, y);
            }
        }
        if let Some(y) = done {
            chip(ui, &format!("{}  {y}", icons::CHECK), colors::green(), None);
            if ui.small_button("Undo").clicked() {
                s.set_year(&it.rel_path, None);
            }
        } else if let Some(y) = sug
            && ui.small_button(format!("{}  {y}", icons::CHECK)).clicked()
        {
            s.set_year(&it.rel_path, Some(y));
        }
    });
}

/// Large preview of one uncertain file with the year decision beside it.
fn lightbox(s: &mut SortFlow, app: &mut App, ui: &mut egui::Ui) {
    let Some((list, mut i, mut year)) = s.lightbox.take() else { return };
    let Some(a) = s.analysis.clone() else { return };
    let Some(it) = list.get(i).and_then(|rel| a.items.iter().find(|x| &x.rel_path == rel)) else { return };
    let mut close = false;
    let mut step: isize = 0;
    let mut confirm = false;
    let screen = ui.ctx().content_rect();
    egui::Modal::new(egui::Id::unique("sort-lightbox")).show(ui.ctx(), |ui| {
        let w = (screen.width() * 0.9).min(1500.0);
        let h = (screen.height() * 0.86).min(1000.0);
        ui.set_width(w);
        ui.horizontal_top(|ui| {
            let pw = w - 340.0;
            let (rect, _) = ui.allocate_exact_size(vec2(pw, h), Sense::hover());
            ui.painter().rect_filled(rect, 8.0, Color32::BLACK);
            let shown = a.abs(&it.rel_path).is_some_and(|p| {
                shell::thumb(app, ui, &p, cs_thumb::PREVIEW_SIZE, rect, false)
                    || shell::thumb(app, ui, &p, cs_thumb::DEFAULT_SIZE, rect, false)
            });
            if !shown {
                let t = if it.kind == MediaKind::Video {
                    "Video: no preview for this kind of video (the optional FFmpeg pack in Settings reads more kinds)"
                } else {
                    "Loading the preview…"
                };
                ui.painter().text(rect.center(), Align2::CENTER_CENTER, t, FontId::proportional(15.0), colors::muted());
            }
            for (d, icon, x) in
                [(-1isize, icons::CHEVRON_LEFT, rect.left() + 30.0), (1, icons::CHEVRON_RIGHT, rect.right() - 30.0)]
            {
                let enabled = if d < 0 { i > 0 } else { i + 1 < list.len() };
                let b = egui::Rect::from_center_size(egui::pos2(x, rect.center().y), vec2(44.0, 64.0));
                let r = ui.interact(b, egui::Id::unique(("lb-nav", d)), Sense::click());
                if enabled {
                    ui.painter().rect_filled(b, 8.0, Color32::from_black_alpha(if r.hovered() { 200 } else { 120 }));
                    ui.painter().text(
                        b.center(),
                        Align2::CENTER_CENTER,
                        icon,
                        FontId::proportional(26.0),
                        Color32::WHITE,
                    );
                    if r.clicked() {
                        step = d;
                    }
                }
            }
            ui.vertical(|ui| {
                ui.set_width(320.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("{} of {}", i + 1, list.len())).color(colors::muted()));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(format!("{}  Close", icons::CLOSE)).on_hover_text("Esc").clicked() {
                            close = true;
                        }
                    });
                });
                ui.label(RichText::new(name_of(&it.rel_path)).font(bold(20.0)));
                ui.label(RichText::new(folder_of(&it.rel_path)).monospace().color(colors::muted()));
                if it.flags.iter().any(|f| f.starts_with("damaged")) {
                    chip(ui, "damaged file", colors::red_text(), None);
                }
                if let Decision::Review { reason, .. } = &it.decision {
                    ui.label(reason);
                }
                ui.horizontal_wrapped(|ui| {
                    for (label, c, note, distrusted) in s.evidence(it, 20) {
                        let c = if distrusted { colors::muted() } else { c };
                        chip(ui, &label, c, Some(&note));
                    }
                });
                ui.add_space(14.0);
                ui.label(RichText::new("Year this photo was taken").font(bold(15.0)));
                let sug = s.suggested(it);
                ui.horizontal(|ui| {
                    let r = ui.add(
                        egui::TextEdit::singleline(&mut year)
                            .hint_text(sug.map(|y| y.to_string()).unwrap_or_else(|| "Year".into()))
                            .desired_width(90.0)
                            .id_salt("lb-year"),
                    );
                    if !r.has_focus() && !r.lost_focus() {
                        r.request_focus();
                    }
                    if accent(ui, true, "Confirm") {
                        confirm = true;
                    }
                });
                if let Some(y) = sug {
                    ui.label(
                        RichText::new(format!("Enter takes the suggestion ({y}) when the box is empty."))
                            .color(colors::muted())
                            .small(),
                    );
                }
                if let Some(y) = s.resolutions.get(&it.rel_path).copied() {
                    ui.horizontal(|ui| {
                        chip(ui, &format!("{}  {y} confirmed", icons::CHECK), colors::green(), None);
                        if ui.small_button("Undo").clicked() {
                            let rel = it.rel_path.clone();
                            s.set_year(&rel, None);
                            year.clear();
                        }
                    });
                }
                ui.add_space(10.0);
                ui.label(
                    RichText::new("← / → previous / next · Enter confirm and go on · Esc close")
                        .color(colors::muted())
                        .small(),
                );
            });
        });
        let keys = ui.input(|inp| {
            (
                inp.key_pressed(Key::Escape),
                inp.key_pressed(Key::Enter),
                inp.key_pressed(Key::ArrowLeft),
                inp.key_pressed(Key::ArrowRight),
            )
        });
        let typing = !year.is_empty();
        close |= keys.0;
        confirm |= keys.1;
        if keys.2 && !typing {
            step = -1;
        }
        if keys.3 && !typing {
            step = 1;
        }
    });
    if confirm {
        let y: Option<i16> = year.trim().parse().ok().or(s.suggested(it));
        if y.is_some() {
            let rel = it.rel_path.clone();
            s.set_year(&rel, y);
            step = 1;
        }
    }
    if step != 0 {
        let to = (i as isize + step).clamp(0, list.len() as isize - 1) as usize;
        if to != i {
            i = to;
            year = list.get(i).and_then(|r| s.resolutions.get(r)).map(|y| y.to_string()).unwrap_or_default();
        }
    }
    if !close {
        s.lightbox = Some((list, i, year));
    }
}

fn naming(s: &mut SortFlow, ui: &mut egui::Ui) {
    let Some(a) = s.analysis.clone() else { return };
    if s.examples.is_empty() {
        s.examples = NAMING
            .iter()
            .map(|(_, _, v)| v.and_then(|v| cs_app::sort::check_naming(&a.items, v, 3).ok()).unwrap_or_default())
            .collect();
    }
    if s.checked != s.template {
        s.checked = s.template.clone();
        s.custom = cs_app::sort::check_naming(&a.items, &s.template, 6);
    }
    page(ui, "sort-naming", 920.0, |ui| {
        heading(
            ui,
            "How should the files be named?",
            "The examples use your own files. Files whose date is only known to the year keep their original name.",
        );
        for (k, (title, text, _)) in NAMING.iter().enumerate() {
            let on = s.naming_choice == k;
            let mut dot = false;
            let r = egui::Frame::new()
                .fill(if on { colors::accent().gamma_multiply(0.15) } else { colors::panel() })
                .stroke(Stroke::new(1.5, if on { colors::accent() } else { colors::cell_hover() }))
                .corner_radius(10.0)
                .inner_margin(14.0)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        dot = ui.radio(on, "").clicked();
                        ui.vertical(|ui| {
                            ui.set_width(280.0);
                            ui.label(RichText::new(*title).font(bold(15.0)));
                            ui.label(RichText::new(*text).color(colors::muted()).small());
                        });
                        ui.vertical(|ui| {
                            if k == NAMING.len() - 1 {
                                if !on {
                                    ui.label(
                                        RichText::new(format!("e.g. {}", s.template))
                                            .monospace()
                                            .color(colors::muted()),
                                    );
                                }
                            } else {
                                for (from, to) in s.examples.get(k).into_iter().flatten() {
                                    ui.add(
                                        egui::Label::new(RichText::new(format!("{from} → {to}")).monospace().small())
                                            .truncate(),
                                    );
                                }
                            }
                        });
                    });
                })
                .response
                .interact(Sense::click());
            if r.clicked() || dot {
                s.naming_choice = k;
            }
            ui.add_space(8.0);
        }
        if s.naming_choice == NAMING.len() - 1 {
            card(ui, |ui| {
                ui.label(RichText::new("Your pattern").font(bold(15.0)));
                let te = egui::TextEdit::singleline(&mut s.template)
                    .font(egui::TextStyle::Monospace)
                    .desired_width(f32::INFINITY);
                let r = ui.add(te);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Add:").color(colors::muted()));
                    for (tok, label) in TOKENS {
                        if ui.small_button(label).on_hover_text(format!("Insert {tok}")).clicked() {
                            // Insert at the cursor if the box had one, else at the end.
                            let at = egui::TextEdit::load_state(ui.ctx(), r.id)
                                .and_then(|st| st.cursor.char_range())
                                .map(|c| c.primary.index.0)
                                .unwrap_or_else(|| s.template.chars().count());
                            let byte = s.template.char_indices().nth(at).map_or(s.template.len(), |(b, _)| b);
                            s.template.insert_str(byte, tok);
                        }
                    }
                });
                match &s.custom {
                    Err(e) => problem(ui, &format!("{}  {e}", icons::CLOSE)),
                    Ok(ex) => {
                        ui.label(
                            RichText::new(format!("{}  This pattern is fine.", icons::CHECK)).color(colors::green()),
                        );
                        for (from, to) in ex {
                            ui.label(RichText::new(format!("{from} → {to}")).monospace().small());
                        }
                    }
                }
                ui.label(
                    RichText::new(
                        "Rules: must contain the original name or the full date and time (down to the second), at most \
                         80 characters, and none of / \\ : * ? \" < > |. The file extension is added automatically.",
                    )
                    .color(colors::muted())
                    .small(),
                );
            });
        }
        ui.add_space(12.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let ok = s.naming_choice != NAMING.len() - 1 || s.custom.is_ok();
            if primary(ui, ok, &format!("Continue to final check {}", icons::CHEVRON_RIGHT)) {
                s.plan = None;
                s.step = 4;
            }
            if ui.button(format!("{}  Back", icons::BACK)).clicked() {
                s.step = if a.review.is_empty() { 1 } else { 2 };
            }
        });
    });
}

fn final_check(s: &mut SortFlow, app: &mut App, ui: &mut egui::Ui) {
    let ctx = ui.ctx().clone();
    if s.plan.is_none() && !s.planning && s.error.is_none() {
        s.start_plan(&ctx);
    }
    page(ui, "sort-plan", 1000.0, |ui| {
        if let Some(e) = s.error.clone() {
            problem(ui, &e);
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button(format!("{}  File names", icons::BACK)).clicked() {
                    s.error = None;
                    s.step = 3;
                }
                if ui.button(format!("{}  Try again", icons::REFRESH)).clicked() {
                    s.error = None;
                }
            });
            return;
        }
        let Some((_, p)) = s.plan.clone() else {
            let note = "Checking what is already in the destination. A big one can take a few minutes.";
            crate::work::panel(
                ui,
                "sort-plan",
                &crate::work::Job {
                    tone: crate::work::Tone::Sort,
                    title: "Planning",
                    note,
                    done: 0,
                    total: 0,
                    unit: "files",
                },
                false,
            );
            return;
        };
        if !p.ready {
            card(ui, |ui| {
                ui.label(RichText::new("Your source is already organised into month folders").font(bold(20.0)));
                ui.label(RichText::new("For example:").color(colors::muted()));
                for (f, n) in p.month_folders.iter().take(8) {
                    ui.label(RichText::new(format!("•  {f}  ({})", plural(*n, "file", "files"))).monospace());
                }
                if p.month_folders.len() > 8 {
                    ui.label(RichText::new(format!("… and {} more", p.month_folders.len() - 8)).color(colors::muted()));
                }
                ui.add_space(8.0);
                ui.label("How should these be sorted?");
                ui.horizontal(|ui| {
                    for (m, title, ex) in [
                        ("keep", "Keep the month folders", "2005\\03\\photo.jpg"),
                        ("flatten", "Put everything in the year folder", "2005\\photo.jpg"),
                    ] {
                        let mut job = egui::text::LayoutJob::default();
                        for (t, f, c) in [
                            (format!("{title}\n"), bold(15.0), colors::text()),
                            (ex.to_string(), FontId::monospace(13.0), colors::muted()),
                        ] {
                            job.append(&t, 0.0, egui::TextFormat::simple(f, c));
                        }
                        let b = egui::Button::new(job).min_size(vec2(300.0, 60.0));
                        if ui.add(b).clicked() {
                            s.months = m;
                            s.start_plan(&ctx);
                        }
                    }
                });
            });
            return;
        }
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("FINAL CHECK").color(colors::accent()).font(bold(12.0)));
                ui.label(RichText::new(format!("{} files · {}", p.files, bytes(p.total_bytes))).font(bold(26.0)));
                ui.label(
                    RichText::new(format!(
                        "{} in {}",
                        match (s.here, s.here_names_only) {
                            (true, true) => "get a new name; they stay in their folders".to_string(),
                            (true, false) => format!("go into {} year folders", p.per_year.len()),
                            _ if s.moving => format!("will be moved into {} year folders", p.per_year.len()),
                            _ => format!("will be copied into {} year folders", p.per_year.len()),
                        },
                        s.target()
                    ))
                    .color(colors::muted()),
                );
            });
            if s.months != "ask" {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("Change month-folder choice").clicked() {
                        s.months = "ask";
                        s.start_plan(&ctx);
                    }
                });
            }
        });
        ui.add_space(10.0);
        let w = (ui.available_width() - 36.0) / 4.0;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            if s.here {
                let how = if s.here_names_only { "get a new name" } else { "go to their year folder" };
                stat(ui, w, &p.files.to_string(), "to sort", how, colors::text());
                let n = p.already_placed.to_string();
                stat(ui, w, &n, "in place already", "nothing to do for these", colors::text());
            } else {
                stat(
                    ui,
                    w,
                    &p.duplicates.to_string(),
                    "duplicates not copied",
                    &format!("{} saved", bytes(p.saved_bytes)),
                    colors::text(),
                );
                stat(
                    ui,
                    w,
                    &p.already_in_destination.to_string(),
                    "already in destination",
                    "same photo already there, not copied again",
                    colors::text(),
                );
            }
            stat(ui, w, &p.unresolved.to_string(), "left for later", "no year confirmed in Check", colors::text());
            stat(ui, w, &p.renamed.to_string(), "renamed", "naming scheme or _1 for clashes", colors::text());
        });
        ui.add_space(12.0);
        // Without year folders the years say nothing here.
        let years = !(s.here && s.here_names_only);
        if years {
            card(ui, |ui| {
                let max = p.per_year.values().copied().max().unwrap_or(1).max(1) as f32;
                let h = (p.per_year.len() as f32 * 32.0).min(240.0);
                egui::ScrollArea::vertical().id_salt("plan-years").max_height(240.0).min_scrolled_height(h).show(
                    ui,
                    |ui| {
                        for (y, n) in &p.per_year {
                            ui.horizontal(|ui| {
                                ui.add_sized([48.0, 18.0], egui::Label::new(RichText::new(y.to_string()).monospace()));
                                let bw = ui.available_width() - 70.0;
                                let (r, _) = ui.allocate_exact_size(vec2(bw, 10.0), Sense::hover());
                                ui.painter().rect_filled(r, 4.0, colors::cell());
                                let mut f = r;
                                f.set_width(bw * *n as f32 / max);
                                ui.painter().rect_filled(f, 4.0, colors::accent());
                                ui.label(RichText::new(n.to_string()).color(colors::muted()));
                            });
                        }
                    },
                );
            });
        }
        ui.add_space(12.0);
        plan_preview(s, app, ui, &p);
        ui.add_space(12.0);
        let unfit = s
            .moving
            .then(|| cs_app::sort::move_problem(std::path::Path::new(s.source.trim()), p.total_bytes))
            .flatten();
        if let Some(e) = &unfit {
            problem(ui, e);
            ui.add_space(8.0);
        }
        ui.horizontal(|ui| {
            if s.moving {
                ui.checkbox(
                    &mut s.move_confirmed,
                    RichText::new("I understand: originals go to the Recycle Bin after each verified copy.")
                        .color(colors::amber()),
                );
            } else if s.here {
                ui.label(
                    RichText::new("Files are only renamed, never replaced. Undo puts them back.")
                        .color(colors::muted()),
                );
            } else {
                ui.label(
                    RichText::new("Every copy is verified byte-for-byte, keeps its dates, and can be undone.")
                        .color(colors::muted()),
                );
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let can = p.ready && p.files > 0 && !s.busy() && (!s.moving || s.move_confirmed) && unfit.is_none();
                let label = match (s.here, s.moving) {
                    (true, _) => "Sort in place",
                    (_, true) => "Start moving",
                    _ => "Start copying",
                };
                if primary(ui, can, label) {
                    s.start_run(&ctx);
                }
                if ui.button(format!("{}  File names", icons::BACK)).clicked() {
                    s.step = 3;
                }
            });
        });
    });
}

/// A preview row: source, what is on the right, and an optional chip (text, tooltip).
type PlanRow = (String, String, Option<(String, String)>);

fn plan_preview(s: &mut SortFlow, app: &mut App, ui: &mut egui::Ui, p: &PlanSummary) {
    let Some(a) = s.analysis.clone() else { return };
    let renamed: Vec<&cs_app::sort::PreviewRow> = p.sample.iter().filter(|r| r.taken_by.is_some()).collect();
    card(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Preview").font(bold(16.0)));
            ui.add_space(10.0);
            let more = if renamed.len() == 500 { "+" } else { "" };
            for (v, label, tip) in [
                (PlanShow::All, format!("All {}", p.files), ""),
                (
                    PlanShow::Renamed,
                    format!("Name taken {}{more}", renamed.len()),
                    "Their name was already taken, so a number is added",
                ),
                (
                    PlanShow::There,
                    format!("Already there {}", p.already_in_destination),
                    "The same photo is already in the destination; it is not copied again",
                ),
            ] {
                // Sorting in place compares with nothing.
                if v == PlanShow::There && s.here {
                    continue;
                }
                let r = ui.selectable_label(s.show == v, label);
                let r = if tip.is_empty() { r } else { r.on_hover_text(tip) };
                if r.clicked() {
                    s.show = v;
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut s.search)
                        .hint_text(format!("{}  Filter…", icons::SEARCH))
                        .desired_width(180.0),
                );
            });
        });
        ui.label(
            RichText::new(if s.here {
                "No file is ever replaced. Folders that already exist are used as they are. Click a picture to see it large."
            } else {
                "Nothing in the destination is ever overwritten or changed. Folders that already exist are used as they \
                 are. Click a picture to see it large."
            })
            .color(colors::muted())
            .small(),
        );
        let q = s.search.to_lowercase();
        let m = |t: &[&str]| q.is_empty() || t.join(" ").to_lowercase().contains(&q);
        // (src, right-hand text, chip, chip tip)
        let rows: Vec<PlanRow> = match s.show {
            PlanShow::There => p
                .already_there
                .iter()
                .filter(|r| m(&[&r.src, &r.existing]))
                .map(|r| (r.src.clone(), r.existing.clone(), Some(("already there".into(), String::new()))))
                .collect(),
            v => p
                .sample
                .iter()
                .filter(|r| v == PlanShow::All || r.taken_by.is_some())
                .filter(|r| m(&[&r.src, &r.dst]))
                .map(|r| {
                    let chip = r.taken_by.map(|t| {
                        if t == "destination" {
                            (
                                "name taken in destination".to_string(),
                                format!(
                                    "A different file called “{}” is already in this folder of the destination. It stays \
                                     as it is; this one gets a number added.",
                                    name_of(&r.src)
                                ),
                            )
                        } else {
                            (
                                "same name as another photo".to_string(),
                                "Another photo in this run has the same name. Both are kept; this one gets a number added.".into(),
                            )
                        }
                    });
                    (r.src.clone(), r.dst.clone(), chip)
                })
                .collect(),
        };
        let h = (rows.len() as f32 * 52.0).min(420.0);
        egui::ScrollArea::vertical()
            .id_salt("plan-rows")
            .auto_shrink([false, true])
            .max_height(420.0)
            .min_scrolled_height(h)
            .show_rows(ui, 48.0, rows.len(), |ui, range| {
                for (src, dst, ch) in &rows[range] {
                    ui.horizontal(|ui| {
                        let (r, resp) = ui.allocate_exact_size(vec2(44.0, 44.0), Sense::click());
                        ui.painter().rect_filled(r, 6.0, colors::cell());
                        let abs = a.abs(src);
                        let shown =
                            abs.as_ref().is_some_and(|p| shell::thumb(app, ui, p, cs_thumb::DEFAULT_SIZE, r, true));
                        if !shown {
                            let ext = src.rsplit('.').next().unwrap_or("").to_uppercase();
                            ui.painter().text(
                                r.center(),
                                Align2::CENTER_CENTER,
                                ext,
                                FontId::proportional(11.0),
                                colors::muted(),
                            );
                        }
                        if resp.on_hover_text("Show large").clicked()
                            && let Some(p) = abs
                        {
                            s.big = Some((p, src.clone()));
                        }
                        let half = (ui.available_width() - 30.0) / 2.0;
                        ui.allocate_ui_with_layout(
                            vec2(half, 44.0),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                ui.set_width(half);
                                ui.add(
                                    egui::Label::new(RichText::new(src).monospace().color(colors::muted())).truncate(),
                                )
                                .on_hover_text(src);
                            },
                        );
                        ui.label(RichText::new(icons::CHEVRON_RIGHT).color(colors::muted()));
                        ui.horizontal(|ui| {
                            if let Some((c, tip)) = ch {
                                chip(
                                    ui,
                                    c,
                                    if s.show == PlanShow::There { colors::muted() } else { colors::amber() },
                                    Some(tip),
                                );
                            }
                            ui.add(egui::Label::new(RichText::new(dst).monospace()).truncate()).on_hover_text(dst);
                        });
                    });
                }
            });
        if rows.is_empty() {
            let t = match s.show {
                PlanShow::There => "Nothing from this source is in the destination yet.",
                PlanShow::Renamed => "No name clashes: every file keeps its name.",
                PlanShow::All => "No files match.",
            };
            ui.label(RichText::new(t).color(colors::muted()));
        }
        if s.show == PlanShow::All && p.sample.len() < p.files {
            ui.label(
                RichText::new(format!(
                    "Showing {} of {} files (files whose name was taken come first).",
                    p.sample.len(),
                    p.files
                ))
                .color(colors::muted())
                .small(),
            );
        }
        for n in &p.notes {
            ui.label(RichText::new(format!("Note: {n}")).color(colors::muted()).small());
        }
    });
}

fn big_view(s: &mut SortFlow, app: &mut App, ui: &mut egui::Ui) {
    let Some((path, title)) = s.big.clone() else { return };
    let screen = ui.ctx().content_rect();
    let mut close = ui.input(|i| i.key_pressed(Key::Escape));
    egui::Modal::new(egui::Id::unique("sort-big")).show(ui.ctx(), |ui| {
        let (w, h) = ((screen.width() * 0.88).min(1500.0), (screen.height() * 0.8).min(1000.0));
        let (rect, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
        ui.painter().rect_filled(rect, 6.0, Color32::BLACK);
        if !shell::thumb(app, ui, &path, cs_thumb::PREVIEW_SIZE, rect, false) {
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                "Loading…",
                FontId::proportional(15.0),
                colors::muted(),
            );
        }
        ui.horizontal(|ui| {
            ui.label(RichText::new(&title).monospace().small());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Close (Esc)").clicked() {
                    close = true;
                }
            });
        });
    });
    if close {
        s.big = None;
    }
}

fn run_view(s: &mut SortFlow, app: &mut App, ui: &mut egui::Ui) {
    let ctx = ui.ctx().clone();
    page(ui, "sort-run", 820.0, |ui| {
        if let Some((d, t, b)) = s.running {
            let title = match (s.here, s.moving) {
                (true, _) => "Sorting your photos in place",
                (_, true) => "Moving your photos",
                _ => "Copying your photos",
            };
            let note = if s.here {
                "Files are renamed on the same drive, nothing is copied.".to_string()
            } else {
                format!("{} written. Every copy is read again and compared.", bytes(b))
            };
            crate::work::panel(
                ui,
                "sort-run",
                &crate::work::Job {
                    tone: crate::work::Tone::Sort,
                    title,
                    note: &note,
                    done: d as u64,
                    total: t as u64,
                    unit: "files",
                },
                false,
            );
            ui.add_space(8.0);
            ui.label(
                RichText::new("Safe to interrupt: the next run goes on where this one stopped.").color(colors::muted()),
            );
        }
        if let Some(e) = s.error.clone() {
            card(ui, |ui| {
                ui.label(RichText::new("Something went wrong").font(bold(20.0)).color(colors::red_text()));
                ui.label(&e);
                ui.label(RichText::new("Your originals are untouched.").color(colors::muted()));
                if s.report.is_none()
                    && s.running.is_none()
                    && ui.button(format!("{}  Back to final check", icons::BACK)).clicked()
                {
                    s.error = None;
                    s.plan = None;
                    s.step = 4;
                }
            });
        }
        let Some(r) = s.report.clone() else { return };
        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(icons::CHECK_CIRCLE).size(44.0).color(colors::green()));
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "{} files {}",
                            r.copied,
                            match (s.here, s.moving) {
                                (true, _) => "sorted in place",
                                (_, true) => "moved and verified",
                                _ => "copied and verified",
                            }
                        ))
                        .font(bold(24.0)),
                    );
                    ui.label(RichText::new(format!("{} in {}", bytes(r.bytes), s.target())).color(colors::muted()));
                });
            });
        });
        ui.add_space(8.0);
        ui.horizontal_top(|ui| {
            if r.trashed > 0 {
                stat(ui, 180.0, &r.trashed.to_string(), "originals in the Recycle Bin", "", colors::text());
            }
            if r.dirs_removed > 0 {
                stat(ui, 180.0, &r.dirs_removed.to_string(), "empty folders removed", "", colors::text());
            }
            if r.already_present > 0 {
                stat(ui, 180.0, &r.already_present.to_string(), "already present", "", colors::text());
            }
            let c = if r.failed.is_empty() { colors::text() } else { colors::red_text() };
            stat(ui, 180.0, &r.failed.len().to_string(), "failed", "", c);
        });
        for w in &r.warnings {
            ui.label(RichText::new(format!("{}  {w}", icons::WARNING)).color(colors::amber()));
        }
        if !r.failed.is_empty() {
            card(ui, |ui| {
                ui.label(
                    RichText::new(if s.here {
                        "Not sorted (still where they were)"
                    } else {
                        "Not copied (originals untouched)"
                    })
                    .font(bold(16.0)),
                );
                egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                    for (p, e) in &r.failed {
                        ui.label(RichText::new(format!("{p} — {e}")).monospace().small());
                    }
                });
            });
        }
        if let Some(u) = &s.undone {
            undone_card(ui, u, s.here);
        }
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            let b = egui::Button::new(RichText::new("Undo this run").color(Color32::WHITE)).fill(colors::RED);
            if ui.add_enabled(!s.undoing && s.undone.is_none(), b).clicked() {
                s.confirm_undo = true;
            }
            if s.undoing {
                crate::work::wait(ui, crate::work::Tone::Sort, "Undoing …");
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if primary(ui, !s.undoing && s.undone.is_none(), "Open the sorted folder")
                    && let Err(e) = cs_platform::open_in_file_manager(std::path::Path::new(s.target()))
                {
                    s.error = Some(e.to_string());
                }
                if ui.add_enabled(!s.undoing, egui::Button::new("Sort another folder")).clicked() {
                    s.reset();
                }
                if ui.add_enabled(!s.undoing, egui::Button::new(format!("{}  Back to Tools", icons::TOOLS))).clicked() {
                    s.reset();
                    app.go(crate::shell::Screen::Tools);
                }
            });
        });
        let _ = &ctx;
    });
}

/// What an undo did, and what it could not do.
fn undone_card(ui: &mut egui::Ui, u: &cs_exec::UndoReport, here: bool) {
    card(ui, |ui| {
        ui.label(RichText::new("Run undone").font(bold(16.0)));
        let restored = if u.restored > 0 { format!(", {} originals restored", u.restored) } else { String::new() };
        ui.label(if here {
            format!("{} files are back where they were.", u.restored)
        } else {
            format!("{} copies removed{restored}, {} folders removed.", u.removed, u.dirs_removed)
        });
        for k in &u.kept_modified {
            ui.label(RichText::new(format!("Kept (changed since then): {k}")).monospace().small());
        }
        for (p, e) in &u.failed {
            ui.label(RichText::new(format!("Not undone: {p} — {e}")).monospace().small().color(colors::amber()));
        }
    });
}

fn undo_question(s: &mut SortFlow, ui: &mut egui::Ui) {
    if !s.confirm_undo {
        return;
    }
    let ctx = ui.ctx().clone();
    egui::Modal::new(egui::Id::unique("sort-undo")).show(&ctx, |ui| {
        ui.set_width(440.0);
        ui.label(RichText::new("Undo this run?").font(bold(18.0)));
        ui.add_space(6.0);
        let extra = if s.moving { " and the originals put back." } else { "." };
        ui.label(if s.here {
            "Every file goes back to its old folder and gets its old name back.".to_string()
        } else {
            format!("Copies that you have not changed will be removed{extra}")
        });
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            let b = egui::Button::new(RichText::new("  Undo  ").color(Color32::WHITE)).fill(colors::RED);
            if ui.add(b).clicked() {
                s.confirm_undo = false;
                s.start_undo(&ctx);
            }
            if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                s.confirm_undo = false;
            }
        });
    });
}
