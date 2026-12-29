//! Find duplicates, like the Tauri app's Duplicates screen: choose folders → check (read only, live progress)
//! → the sets beside a large preview, choose which copy to keep → move the extra copies to a "duplicates"
//! folder (undoable), put them in the Recycle Bin, or only save a list. Near-duplicate sets (the same photo
//! made smaller or saved again) are left alone until the user ticks "include this set"; up to 4 versions can
//! be compared side by side, where "Keep this one" picks the copy to keep. Logic: `cs_app::dups`.
//!
//! Keys on the results: ↑ / ↓ previous / next set · 1–9 keep that copy · Space include or leave alone.

use crate::shell::{self, bytes, card, chip, page, primary};
use crate::sortflow::plural;
use crate::{App, bold, colors, icons};
use cs_app::dups::{Action, DupReport, DupScan};
use cs_model::MediaKind;
use egui::{Align2, Color32, FontId, Key, RichText, Sense, Stroke, vec2};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

#[derive(PartialEq, Clone, Copy)]
enum Phase {
    Pick,
    Scanning,
    Results,
    Working,
    Done,
}

#[derive(PartialEq, Clone, Copy)]
enum Choice {
    Move,
    Trash,
    Report,
}

enum Msg {
    Progress(usize, usize),
    Scanned(Box<Result<DupScan, String>>),
    Resolved(Result<DupReport, String>),
    Undone(Result<cs_exec::UndoReport, String>),
}

pub struct Dups {
    phase: Phase,
    folders: Vec<PathBuf>,
    typed: String,
    include_all: bool,
    similar: bool,
    progress: (usize, usize),
    scan: Option<Arc<DupScan>>,
    keep: HashMap<String, usize>,
    skip: HashSet<String>,
    sel: usize,
    shown: usize,
    /// Near-duplicates: which copy the large preview shows (None = the one to keep).
    peek: Option<usize>,
    choice: Choice,
    target: String,
    bin_off: Option<String>,
    report: Option<DupReport>,
    undone: Option<cs_exec::UndoReport>,
    undoing: bool,
    error: Option<String>,
    saved: Option<PathBuf>,
    ask: Option<Ask>,
    scroll_sel: bool,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
}

#[derive(PartialEq, Clone, Copy)]
enum Ask {
    Trash,
    Undo,
}

impl Default for Dups {
    fn default() -> Self {
        let (tx, rx) = channel();
        Self {
            phase: Phase::Pick,
            folders: Vec::new(),
            typed: String::new(),
            include_all: false,
            similar: false,
            progress: (0, 0),
            scan: None,
            keep: HashMap::new(),
            skip: HashSet::new(),
            sel: 0,
            shown: 60,
            peek: None,
            choice: Choice::Move,
            target: String::new(),
            bin_off: None,
            report: None,
            undone: None,
            undoing: false,
            error: None,
            saved: None,
            ask: None,
            scroll_sel: false,
            tx,
            rx,
        }
    }
}

impl Dups {
    /// At work now, and how far (if that is known).
    pub fn work(&self) -> Option<Option<f32>> {
        let (d, t) = if self.phase == Phase::Scanning { self.progress } else { (0, 0) };
        self.busy().then(|| (t > 0).then(|| d as f32 / t as f32))
    }
    pub fn busy(&self) -> bool {
        matches!(self.phase, Phase::Scanning | Phase::Working) || self.undoing
    }
    pub fn popup(&self) -> bool {
        self.ask.is_some()
    }
    pub fn in_progress(&self) -> bool {
        self.phase != Phase::Pick
    }
    pub fn state_text(&self) -> Vec<String> {
        let mut v = vec![format!(
            "dups.phase={} dups.folders={} dups.error={:?} dups.sel={} dups.choice={}",
            match self.phase {
                Phase::Pick => "pick",
                Phase::Scanning => "scanning",
                Phase::Results => "results",
                Phase::Working => "working",
                Phase::Done => "done",
            },
            self.folders.len(),
            self.error,
            self.sel,
            match self.choice {
                Choice::Move => "move",
                Choice::Trash => "trash",
                Choice::Report => "report",
            }
        )];
        if let Some(s) = &self.scan {
            let keep: Vec<String> =
                s.groups.iter().map(|g| format!("{}", self.keep.get(&g.hash).copied().unwrap_or(9))).collect();
            v.push(format!(
                "dups.groups={} dups.similar={} dups.scanned={} dups.skipped={} dups.keep={}",
                s.groups.len(),
                s.similar_groups,
                s.files_scanned,
                self.skip.len(),
                keep.join(",")
            ));
        }
        if let Some(r) = &self.report {
            v.push(format!("dups.moved={} dups.trashed={} dups.left={}", r.moved, r.trashed, r.skipped.len()));
        }
        if let Some(u) = &self.undone {
            v.push(format!("dups.undone={}", u.removed + u.restored));
        }
        v
    }

    /// Start again with just this folder (right-click a folder → Find duplicates).
    pub fn start_with(&mut self, folder: PathBuf) {
        self.reset();
        self.folders.clear();
        self.add_folder(folder);
    }

    fn reset(&mut self) {
        let keep = (std::mem::take(&mut self.folders), self.include_all, self.similar);
        *self = Self::default();
        (self.folders, self.include_all, self.similar) = keep;
    }

    /// "Keep this one" in Compare side by side.
    pub fn keep_copy(&mut self, group: &str, i: usize) {
        self.keep.insert(group.to_string(), i);
        self.peek = None;
    }

    fn add_folder(&mut self, p: PathBuf) {
        if !p.as_os_str().is_empty() && !self.folders.contains(&p) {
            self.folders.push(p);
            self.bin_off = cs_app::dups::bin_problem(&self.folders);
        }
    }

    fn poll(&mut self, ctx: &egui::Context) {
        let msgs: Vec<Msg> = self.rx.try_iter().collect();
        for m in msgs {
            match m {
                Msg::Progress(d, t) => self.progress = (d, t),
                Msg::Scanned(r) => match *r {
                    Ok(s) => {
                        self.keep = s.groups.iter().map(|g| (g.hash.clone(), g.keep)).collect();
                        // Near-duplicates are NOT the same file: nothing happens to them until the user has
                        // compared them and ticked "include this set".
                        self.skip = s.groups.iter().filter(|g| g.similar).map(|g| g.hash.clone()).collect();
                        self.target = cs_app::dups::default_target(&self.folders).display().to_string();
                        self.bin_off = cs_app::dups::bin_problem(&self.folders);
                        if self.bin_off.is_some() && self.choice == Choice::Trash {
                            self.choice = Choice::Move;
                        }
                        self.scan = Some(Arc::new(s));
                        self.sel = 0;
                        self.shown = 60;
                        self.phase = Phase::Results;
                    }
                    Err(e) => {
                        self.error = Some(e);
                        self.phase = Phase::Pick;
                    }
                },
                Msg::Resolved(r) => match r {
                    Ok(rep) => {
                        self.report = Some(rep);
                        self.phase = Phase::Done;
                    }
                    Err(e) => {
                        self.error = Some(e);
                        self.phase = Phase::Results;
                    }
                },
                Msg::Undone(r) => {
                    self.undoing = false;
                    match r {
                        Ok(u) => self.undone = Some(u),
                        Err(e) => self.error = Some(e),
                    }
                }
            }
        }
        let _ = ctx;
    }

    fn start_scan(&mut self, cache: PathBuf, ctx: &egui::Context) {
        self.error = None;
        self.phase = Phase::Scanning;
        self.progress = (0, 0);
        let (tx, ctx, roots, all, sim) =
            (self.tx.clone(), ctx.clone(), self.folders.clone(), self.include_all, self.similar);
        std::thread::spawn(move || {
            let (tx2, c2) = (tx.clone(), ctx.clone());
            let last = std::sync::Mutex::new(Instant::now() - Duration::from_secs(1));
            let progress = move |d: usize, t: usize| {
                if let Ok(mut l) = last.lock()
                    && (l.elapsed() > Duration::from_millis(50) || d == t)
                {
                    *l = Instant::now();
                    let _ = tx2.send(Msg::Progress(d, t));
                    c2.request_repaint();
                }
            };
            let r = cs_app::dups::find(&roots, all, sim, &cache, &progress);
            let _ = tx.send(Msg::Scanned(Box::new(r)));
            ctx.request_repaint();
        });
    }

    fn chosen_keep(&self) -> HashMap<String, usize> {
        let Some(s) = &self.scan else { return HashMap::new() };
        s.groups
            .iter()
            .filter(|g| !self.skip.contains(&g.hash))
            .map(|g| (g.hash.clone(), self.keep.get(&g.hash).copied().unwrap_or(g.keep)))
            .collect()
    }

    fn start_resolve(&mut self, journal: PathBuf, ctx: &egui::Context) {
        let Some(scan) = self.scan.clone() else { return };
        let action = match self.choice {
            Choice::Move => Action::MoveTo(PathBuf::from(self.target.trim())),
            Choice::Trash => Action::Trash,
            Choice::Report => return,
        };
        self.error = None;
        self.phase = Phase::Working;
        let keep = self.chosen_keep();
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Resolved(cs_app::dups::resolve(&scan, &keep, &action, &journal)));
            ctx.request_repaint();
        });
    }

    fn start_undo(&mut self, ctx: &egui::Context) {
        self.undoing = true;
        let (tx, ctx, t) = (self.tx.clone(), ctx.clone(), PathBuf::from(self.target.trim()));
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Undone(cs_app::dups::undo(&t)));
            ctx.request_repaint();
        });
    }

    fn keys(&mut self, ctx: &egui::Context) {
        if self.phase != Phase::Results || ctx.text_edit_focused() || self.ask.is_some() {
            return;
        }
        let Some(s) = self.scan.clone() else { return };
        if s.groups.is_empty() {
            return;
        }
        let p = |k: Key| ctx.input(|i| crate::pressed(i, k)).filter(|m| m.is_none());
        let n = self.shown.min(s.groups.len());
        if p(Key::ArrowDown).is_some() {
            self.sel = (self.sel + 1).min(n - 1);
            self.peek = None;
            self.scroll_sel = true;
        }
        if p(Key::ArrowUp).is_some() {
            self.sel = self.sel.saturating_sub(1);
            self.peek = None;
            self.scroll_sel = true;
        }
        let g = &s.groups[self.sel.min(s.groups.len() - 1)];
        let digits =
            [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7, Key::Num8, Key::Num9];
        for (k, key) in digits.iter().enumerate() {
            if p(*key).is_some() && k < g.files.len() && (!self.skip.contains(&g.hash) || g.similar) {
                self.keep.insert(g.hash.clone(), k);
                self.peek = None;
            }
        }
        if p(Key::Space).is_some() && !self.skip.remove(&g.hash) {
            self.skip.insert(g.hash.clone());
        }
    }
}

fn name_of(rel: &str) -> &str {
    rel.rsplit('/').next().unwrap_or(rel)
}

fn when(t: Option<i64>) -> String {
    match t {
        None => "unknown".into(),
        Some(t) => {
            let (y, m, d) = cs_model::civil::civil_from_days(t.div_euclid(86_400));
            format!("{d:02}.{m:02}.{y}")
        }
    }
}

fn problem(ui: &mut egui::Ui, text: &str) {
    egui::Frame::new().fill(colors::RED.gamma_multiply(0.2)).corner_radius(6.0).inner_margin(10.0).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(text).color(colors::red_text()));
    });
}

/// A browser entry for a copy (Compare side by side shows browser entries).
fn entry_of(f: &cs_app::dups::DupFile) -> crate::browse::Entry {
    let ext = f.abs.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    crate::browse::Entry {
        name: f.abs.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        path: f.abs.clone(),
        kind: crate::browse::kind_of(&ext),
        ext,
        size: f.size,
        modified: f.mtime.unwrap_or(0),
    }
}

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    let ctx = ui.ctx().clone();
    let mut d = std::mem::take(&mut app.dups);
    d.poll(&ctx);
    d.keys(&ctx);
    match d.phase {
        Phase::Pick | Phase::Scanning => pick(&mut d, app, ui),
        Phase::Results | Phase::Working => results(&mut d, app, ui),
        Phase::Done => done(&mut d, app, ui),
    }
    questions(&mut d, app, ui);
    app.dups = d;
}

fn pick(d: &mut Dups, app: &mut App, ui: &mut egui::Ui) {
    let ctx = ui.ctx().clone();
    let busy = d.busy();
    page(ui, "dups-pick", 820.0, |ui| {
        ui.label(RichText::new("Find duplicates").font(bold(26.0)));
        ui.label(
            RichText::new(
                "Finds files that are exactly the same, byte for byte, even if their names differ, and if you like also \
                 the same photo saved in another size or quality. Checking only reads files.",
            )
            .color(colors::muted()),
        );
        ui.add_space(12.0);
        if d.phase == Phase::Scanning {
            let (n, t) = d.progress;
            let names: Vec<String> = d.folders.iter().map(|f| f.display().to_string()).collect();
            crate::work::panel(
                ui,
                "dups-scan",
                &crate::work::Job {
                    tone: crate::work::Tone::Dups,
                    title: "Looking for duplicates",
                    note: &names.join(", "),
                    done: n as u64,
                    total: t as u64,
                    unit: "files",
                },
                false,
            );
            return;
        }
        card(ui, |ui| {
            ui.label(RichText::new("Folders to check").font(bold(15.0)));
            if d.folders.is_empty() {
                ui.label(RichText::new("No folder chosen yet.").color(colors::muted()));
            }
            let mut remove = None;
            for (i, f) in d.folders.iter().enumerate() {
                egui::Frame::new().fill(colors::cell()).corner_radius(6.0).inner_margin(8.0).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(f.display().to_string()).monospace());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.add_enabled(!busy, egui::Button::new("Remove").small()).clicked() {
                                remove = Some(i);
                            }
                        });
                    });
                });
            }
            if let Some(i) = remove {
                d.folders.remove(i);
                d.bin_off = cs_app::dups::bin_problem(&d.folders);
            }
            ui.horizontal(|ui| {
                if ui.add_enabled(!busy, egui::Button::new(format!("{}  Add a folder…", icons::PLUS))).clicked()
                    && let Some(p) = shell::pick_folder("Folder to check for duplicates", None)
                {
                    d.add_folder(p);
                }
                let w = (ui.available_width() - 60.0).max(120.0);
                let r = ui.add_enabled(
                    !busy,
                    egui::TextEdit::singleline(&mut d.typed)
                        .hint_text("or type / paste a folder path and press Enter")
                        .desired_width(w),
                );
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                if (ui.add_enabled(!busy && !d.typed.trim().is_empty(), egui::Button::new("Add")).clicked() || enter)
                    && !d.typed.trim().is_empty()
                {
                    let p = PathBuf::from(d.typed.trim());
                    d.typed.clear();
                    d.add_folder(p);
                }
            });
            ui.label(
                RichText::new("You can add several, e.g. an old backup and your picture folder.")
                    .color(colors::muted())
                    .small(),
            );
            ui.add_enabled(
                !busy,
                egui::Checkbox::new(
                    &mut d.include_all,
                    "Also check other file types (documents, music …), not only photos and videos",
                ),
            );
            ui.add_enabled(
                !busy,
                egui::Checkbox::new(
                    &mut d.similar,
                    "Also find near-duplicates: the same photo made smaller or saved again (photos only; slower, as \
                     every photo is looked at once)",
                ),
            );
            if let Some(e) = &d.error {
                problem(ui, e);
            }
            ui.separator();
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if primary(ui, !d.folders.is_empty() && !busy, "Find duplicates") {
                        d.start_scan(app.loader_cache(), &ctx);
                    }
                });
            });
        });
    });
}

fn results(d: &mut Dups, app: &mut App, ui: &mut egui::Ui) {
    let Some(s) = d.scan.clone() else { return };
    let ctx = ui.ctx().clone();
    if s.groups.is_empty() {
        page(ui, "dups-none", 700.0, |ui| {
            card(ui, |ui| {
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new(icons::CHECK_CIRCLE).size(44.0).color(colors::green()));
                    ui.label(RichText::new("No duplicates found").font(bold(22.0)));
                    ui.label(
                        RichText::new(format!("{} checked.", plural(s.files_scanned, "file", "files")))
                            .color(colors::muted()),
                    );
                    ui.add_space(8.0);
                    if primary(ui, true, "Check other folders") {
                        d.reset();
                    }
                });
            });
        });
        return;
    }
    let exact = s.groups.iter().filter(|g| !g.similar).count();
    let similar = s.groups.len() - exact;
    let keep = d.chosen_keep();
    let extras: usize = s.groups.iter().filter(|g| keep.contains_key(&g.hash)).map(|g| g.files.len() - 1).sum();
    let freed: u64 = s
        .groups
        .iter()
        .filter_map(|g| keep.get(&g.hash).map(|&k| (g, k)))
        .map(|(g, k)| g.files.iter().enumerate().filter(|(i, _)| *i != k).map(|(_, f)| f.size).sum::<u64>())
        .sum();
    d.sel = d.sel.min(s.groups.len() - 1);
    page(ui, "dups-results", 1240.0, |ui| {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                let mut t = Vec::new();
                if exact > 0 {
                    t.push(format!("{} identical copies", plural(exact, "file has", "files have")));
                }
                if similar > 0 {
                    t.push(format!("{} near-duplicates", plural(similar, "photo has", "photos have")));
                }
                ui.label(RichText::new(t.join(", ")).font(bold(24.0)));
                let mut sub = format!(
                    "{} checked · {} could be freed from identical copies. The suggested copy to keep is already selected.",
                    plural(s.files_scanned, "file", "files"),
                    bytes(s.bytes_reclaimable)
                );
                if similar > 0 {
                    sub += "\nNear-duplicate sets are left alone until you have compared them and ticked “include this set”.";
                }
                if s.not_compared > 0 {
                    sub += &format!(
                        "\n{} could not be compared for near-duplicates (unreadable, or almost one colour).",
                        plural(s.not_compared, "photo", "photos")
                    );
                }
                ui.label(RichText::new(sub).color(colors::muted()));
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                if ui.add_enabled(!d.busy(), egui::Button::new(format!("{}  Start over", icons::BACK))).clicked() {
                    d.reset();
                }
            });
        });
        ui.add_space(10.0);
        let pane_h = (ui.ctx().content_rect().height() * 0.72).max(420.0);
        ui.horizontal_top(|ui| {
            // The sets.
            ui.allocate_ui_with_layout(vec2(300.0, pane_h), egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.set_width(300.0);
                egui::ScrollArea::vertical().id_salt("dup-sets").max_height(pane_h).auto_shrink([false, false]).show(
                    ui,
                    |ui| {
                        for (gi, g) in s.groups.iter().take(d.shown).enumerate() {
                            let on = d.sel == gi;
                            let off = d.skip.contains(&g.hash);
                            let (r, resp) = ui.allocate_exact_size(vec2(288.0, 62.0), Sense::click());
                            let fill = if on {
                                colors::accent().gamma_multiply(0.22)
                            } else if resp.hovered() {
                                colors::cell()
                            } else {
                                Color32::TRANSPARENT
                            };
                            ui.painter().rect(
                                r,
                                6.0,
                                fill,
                                Stroke::new(1.0, if on { colors::accent() } else { Color32::TRANSPARENT }),
                                egui::StrokeKind::Inside,
                            );
                            let k = d.keep.get(&g.hash).copied().unwrap_or(g.keep).min(g.files.len() - 1);
                            let f = &g.files[k];
                            let mini = egui::Rect::from_min_size(r.min + vec2(6.0, 5.0), vec2(52.0, 52.0));
                            ui.painter().rect_filled(mini, 6.0, colors::cell());
                            let pic = matches!(f.kind, MediaKind::Image | MediaKind::Video)
                                && shell::thumb(app, ui, &f.abs, cs_thumb::DEFAULT_SIZE, mini, true);
                            if !pic {
                                let t = if f.kind == MediaKind::Video {
                                    icons::PLAY.to_string()
                                } else {
                                    f.format.to_uppercase()
                                };
                                ui.painter().text(
                                    mini.center(),
                                    Align2::CENTER_CENTER,
                                    t,
                                    FontId::proportional(12.0),
                                    colors::muted(),
                                );
                            }
                            let tc = if off { colors::muted() } else { colors::text() };
                            let x = mini.right() + 10.0;
                            let w = r.right() - x - 6.0;
                            let g1 = ui.painter().layout(name_of(&f.rel).to_string(), bold(14.0), tc, w);
                            ui.painter().galley(egui::pos2(x, r.top() + 10.0), g1, tc);
                            let what = if g.similar {
                                plural(g.files.len(), "version", "versions")
                            } else {
                                plural(g.files.len(), "copy", "copies")
                            };
                            let mut t2 =
                                format!("{}{what} · {}", if g.similar { "similar · " } else { "" }, bytes(g.size));
                            if off {
                                t2 += " · left alone";
                            }
                            ui.painter().text(
                                egui::pos2(x, r.top() + 34.0),
                                Align2::LEFT_TOP,
                                t2,
                                FontId::proportional(12.5),
                                colors::muted(),
                            );
                            if on && d.scroll_sel {
                                resp.scroll_to_me(None);
                                d.scroll_sel = false;
                            }
                            if resp.clicked() {
                                d.sel = gi;
                                d.peek = None;
                            }
                        }
                        if d.shown < s.groups.len()
                            && ui.button(format!("Show more ({} left)", s.groups.len() - d.shown)).clicked()
                        {
                            d.shown += 100;
                        }
                    },
                );
            });
            // The chosen set.
            let w = ui.available_width();
            ui.allocate_ui_with_layout(vec2(w, pane_h), egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.set_width(w);
                set_pane(d, app, ui, &s, pane_h);
            });
        });
        ui.add_space(14.0);
        decide(d, app, ui, &ctx, extras, freed);
    });
}

fn set_pane(d: &mut Dups, app: &mut App, ui: &mut egui::Ui, s: &DupScan, pane_h: f32) {
    let gi = d.sel;
    let g = &s.groups[gi];
    let kept = d.keep.get(&g.hash).copied().unwrap_or(g.keep);
    let off = d.skip.contains(&g.hash);
    let shown_i = if g.similar { d.peek.unwrap_or(kept) } else { 0 }.min(g.files.len() - 1);
    card(ui, |ui| {
        let big_h = (pane_h * 0.52).max(220.0);
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), big_h), Sense::hover());
        ui.painter().rect_filled(rect, 6.0, colors::cell());
        let f = &g.files[shown_i];
        let pic = matches!(f.kind, MediaKind::Image | MediaKind::Video)
            && (shell::thumb(app, ui, &f.abs, cs_thumb::PREVIEW_SIZE, rect, false)
                || shell::thumb(app, ui, &f.abs, cs_thumb::DEFAULT_SIZE, rect, false));
        if !pic {
            let t = match f.kind {
                MediaKind::Video => "Video: no preview for this kind of video. Use “Show in Explorer” to play it.",
                MediaKind::Image => "Loading the preview…",
                _ => "No preview for this file type. Use “Show in Explorer” to open it.",
            };
            ui.painter().text(rect.center(), Align2::CENTER_CENTER, t, FontId::proportional(14.0), colors::muted());
        }
        if g.similar {
            let px = f.pixels.map(|(w, h)| format!(" · {w} × {h}")).unwrap_or_default();
            let t = format!("{}: {}{px}", shown_i + 1, name_of(&f.rel));
            let gl = ui.painter().layout_no_wrap(t, FontId::proportional(12.5), Color32::WHITE);
            let b = egui::Rect::from_min_size(rect.left_bottom() + vec2(8.0, -30.0), gl.size() + vec2(18.0, 6.0));
            ui.painter().rect_filled(b, 6.0, Color32::from_black_alpha(170));
            ui.painter().galley(b.min + vec2(9.0, 3.0), gl, Color32::WHITE);
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("Set {} of {}", gi + 1, s.groups.len())).strong());
            let sub =
                if g.similar { "different files, same picture".to_string() } else { format!("{} each", bytes(g.size)) };
            ui.label(RichText::new(sub).color(colors::muted()));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let mut inc = !off;
                if ui.checkbox(&mut inc, "include this set").changed() {
                    if inc {
                        d.skip.remove(&g.hash);
                    } else {
                        d.skip.insert(g.hash.clone());
                    }
                }
                let imgs: Vec<usize> =
                    (0..g.files.len()).filter(|&i| g.files[i].kind == MediaKind::Image).take(4).collect();
                if g.similar && imgs.len() >= 2 {
                    let more = if g.files.len() > 4 { " (first 4)" } else { "" };
                    if ui
                        .small_button(format!("{}  Compare side by side{more}", icons::COMPARE))
                        .on_hover_text("See the versions next to each other, zoomed in together")
                        .clicked()
                    {
                        let items = imgs.iter().map(|&i| entry_of(&g.files[i])).collect();
                        app.compare = Some(crate::compare::Compare::for_keeping(items, g.hash.clone(), imgs));
                    }
                }
            });
        });
        if g.similar {
            egui::Frame::new().fill(colors::amber().gamma_multiply(0.15)).corner_radius(6.0).inner_margin(8.0).show(
                ui,
                |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                    RichText::new(
                        "These look like the same photo, but the files are different (another size or quality). Point \
                         at a version to see it above and compare, then choose the one to keep: the suggested one has \
                         the most pixels. Nothing happens to this set until you tick “include this set”.",
                    )
                    .small(),
                );
                },
            );
        } else {
            ui.label(
                RichText::new("These copies are the same picture, byte for byte. Choose where to keep it:")
                    .color(colors::muted())
                    .small(),
            );
        }
        for (i, f) in g.files.iter().enumerate() {
            let is_kept = kept == i;
            let peeked = g.similar && shown_i == i;
            let stroke = if is_kept && !off {
                colors::green()
            } else if peeked {
                colors::accent()
            } else {
                colors::cell_hover()
            };
            let fill = if is_kept && !off { colors::green().gamma_multiply(0.12) } else { Color32::TRANSPARENT };
            let r = egui::Frame::new()
                .fill(fill)
                .stroke(Stroke::new(1.0, stroke))
                .corner_radius(6.0)
                .inner_margin(8.0)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let enabled = !off || g.similar;
                        if ui.add_enabled(enabled, egui::RadioButton::new(is_kept, "")).clicked() {
                            d.keep.insert(g.hash.clone(), i);
                            d.peek = None;
                        }
                        chip(ui, &(i + 1).to_string(), colors::muted(), Some(&format!("Key {}", i + 1)));
                        ui.vertical(|ui| {
                            ui.set_width(ui.available_width() - 240.0);
                            ui.add(egui::Label::new(RichText::new(name_of(&f.rel)).strong()).truncate());
                            let dir = f.abs.parent().map(|p| p.display().to_string()).unwrap_or_default();
                            ui.add(egui::Label::new(RichText::new(&dir).monospace().small()).truncate())
                                .on_hover_text(f.abs.display().to_string());
                            let mut info = String::new();
                            if g.similar {
                                if let Some((w, h)) = f.pixels {
                                    info += &format!("{w} × {h} · ");
                                }
                                info += &format!("{} · ", bytes(f.size));
                            }
                            info += &format!("changed {}", when(f.mtime));
                            if i == g.keep {
                                info += " · suggested";
                            }
                            ui.label(RichText::new(info).color(colors::muted()).small());
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("Show in Explorer").clicked() {
                                let _ = cs_platform::show_file_in_file_manager(&f.abs);
                            }
                            if off {
                                chip(ui, "left alone", colors::muted(), None);
                            } else if is_kept {
                                chip(ui, "keep", colors::green(), None);
                            } else {
                                chip(ui, "extra", colors::amber(), None);
                            }
                        });
                    });
                });
            let resp = r.response.interact(Sense::click());
            if g.similar && resp.hovered() {
                d.peek = Some(i);
            }
            if resp.clicked() && (!off || g.similar) {
                d.keep.insert(g.hash.clone(), i);
                d.peek = None;
            }
            ui.add_space(4.0);
        }
        ui.label(
            RichText::new("↑ ↓ previous / next set · 1–9 keep that copy · Space include or leave alone")
                .color(colors::muted())
                .small(),
        );
    });
}

fn decide(d: &mut Dups, app: &mut App, ui: &mut egui::Ui, ctx: &egui::Context, extras: usize, freed: u64) {
    card(ui, |ui| {
        ui.label(
            RichText::new(format!("What should happen to the {}?", plural(extras, "extra copy", "extra copies")))
                .font(bold(18.0)),
        );
        ui.add_space(4.0);
        let opt = |ui: &mut egui::Ui, on: bool, enabled: bool, add: &mut dyn FnMut(&mut egui::Ui)| -> bool {
            let r = egui::Frame::new()
                .fill(if on { colors::accent().gamma_multiply(0.15) } else { Color32::TRANSPARENT })
                .stroke(Stroke::new(1.0, if on { colors::accent() } else { colors::cell_hover() }))
                .corner_radius(6.0)
                .inner_margin(10.0)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.add_enabled_ui(enabled, |ui| add(ui));
                })
                .response
                .interact(Sense::click());
            ui.add_space(4.0);
            enabled && r.clicked()
        };
        let mut pick = None;
        let on_move = d.choice == Choice::Move;
        let mut browse = false;
        if opt(ui, on_move, true, &mut |ui| {
            ui.horizontal(|ui| {
                if ui.radio(on_move, "").clicked() {
                    pick = Some(Choice::Move);
                }
                ui.label(RichText::new("Move them to a \"duplicates\" folder").strong());
                chip(ui, "recommended · can be undone", colors::green(), None);
            });
            ui.horizontal(|ui| {
                ui.add_space(26.0);
                let w = (ui.available_width() - 110.0).max(150.0);
                ui.add_enabled(
                    on_move,
                    egui::TextEdit::singleline(&mut d.target).font(egui::TextStyle::Monospace).desired_width(w),
                );
                if ui.add_enabled(on_move, egui::Button::new(format!("{}  Choose…", icons::FOLDER))).clicked() {
                    browse = true;
                }
            });
        }) {
            pick = Some(Choice::Move);
        }
        if browse && let Some(p) = shell::pick_folder("Where should the extra copies go?", None) {
            d.target = p.display().to_string();
        }
        let on_trash = d.choice == Choice::Trash;
        let bin_ok = d.bin_off.is_none();
        if opt(ui, on_trash, bin_ok, &mut |ui| {
            ui.horizontal(|ui| {
                if ui.radio(on_trash, "").clicked() {
                    pick = Some(Choice::Trash);
                }
                ui.label(RichText::new("Put them in the Recycle Bin").strong());
                ui.label(RichText::new(format!("frees {}", bytes(freed))).color(colors::muted()));
            });
            if let Some(why) = &d.bin_off {
                ui.label(RichText::new(format!("Not possible here: {why}")).color(colors::muted()).small());
            }
        }) {
            pick = Some(Choice::Trash);
        }
        let on_rep = d.choice == Choice::Report;
        if opt(ui, on_rep, true, &mut |ui| {
            ui.horizontal(|ui| {
                if ui.radio(on_rep, "").clicked() {
                    pick = Some(Choice::Report);
                }
                ui.label(RichText::new("Change nothing, just save a list").strong());
                ui.label(RichText::new("a CSV file that opens in Excel").color(colors::muted()));
            });
        }) {
            pick = Some(Choice::Report);
        }
        if let Some(c) = pick.filter(|c| *c != Choice::Trash || bin_ok) {
            d.choice = c;
        }
        if let Some(e) = &d.error {
            problem(ui, e);
        }
        if let Some(p) = &d.saved {
            ui.label(RichText::new(format!("{}  List saved to {}", icons::CHECK, p.display())).color(colors::green()));
        }
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Before anything moves, each file is checked again. The copy you keep is never touched.")
                    .color(colors::muted()),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let working = d.phase == Phase::Working;
                let label = if working {
                    "Working…".to_string()
                } else {
                    match d.choice {
                        Choice::Move => format!("Move {}", plural(extras, "copy", "copies")),
                        Choice::Trash => format!("Recycle {}", plural(extras, "copy", "copies")),
                        Choice::Report => "Save list…".into(),
                    }
                };
                let ok = !d.busy()
                    && (d.choice == Choice::Report || extras > 0)
                    && (d.choice != Choice::Move || !d.target.trim().is_empty());
                if working {
                    crate::work::wait(ui, crate::work::Tone::Dups, "");
                }
                if primary(ui, ok, &label) {
                    d.error = None;
                    d.saved = None;
                    match d.choice {
                        Choice::Report => {
                            if let Some(p) = rfd::FileDialog::new()
                                .set_title("Save the duplicate list")
                                .set_file_name("duplicates.csv")
                                .add_filter("CSV", &["csv"])
                                .save_file()
                                && let Some(s) = &d.scan
                            {
                                match cs_app::dups::save_csv(s, &p) {
                                    Ok(()) => d.saved = Some(p),
                                    Err(e) => d.error = Some(e),
                                }
                            }
                        }
                        Choice::Trash => d.ask = Some(Ask::Trash),
                        Choice::Move => d.start_resolve(app.data_root.join("journal"), ctx),
                    }
                }
            });
        });
    });
}

fn done(d: &mut Dups, app: &mut App, ui: &mut egui::Ui) {
    let Some(r) = d.report.as_ref().map(|r| (r.moved, r.trashed, r.bytes_freed, r.skipped.clone())) else { return };
    let (moved, trashed, freed, skipped) = r;
    page(ui, "dups-done", 820.0, |ui| {
        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(icons::CHECK_CIRCLE).size(44.0).color(colors::green()));
                ui.vertical(|ui| {
                    let t = if moved > 0 {
                        format!("{} moved", plural(moved, "extra copy", "extra copies"))
                    } else {
                        format!("{} put in the Recycle Bin", plural(trashed, "extra copy", "extra copies"))
                    };
                    ui.label(RichText::new(t).font(bold(24.0)));
                    let mut sub = format!("{} freed in the checked folders", bytes(freed));
                    if moved > 0 {
                        sub += &format!(" · now in {}", d.target.trim());
                    }
                    ui.label(RichText::new(sub).color(colors::muted()));
                });
            });
        });
        if !skipped.is_empty() {
            card(ui, |ui| {
                ui.label(RichText::new(format!("Left alone ({})", skipped.len())).font(bold(16.0)));
                egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                    for (p, why) in &skipped {
                        ui.label(RichText::new(format!("{p} — {why}")).monospace().small());
                    }
                });
            });
        }
        if let Some(u) = &d.undone {
            card(ui, |ui| {
                ui.label(RichText::new("Undone").font(bold(16.0)));
                ui.label(format!("{} copies put back.", u.removed + u.restored));
                for (p, e) in &u.failed {
                    ui.label(RichText::new(format!("{p} — {e}")).monospace().small());
                }
            });
        }
        if let Some(e) = &d.error {
            problem(ui, e);
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if moved > 0 {
                let b = egui::Button::new(RichText::new("Undo: put them back").color(Color32::WHITE)).fill(colors::RED);
                if ui.add_enabled(!d.undoing && d.undone.is_none(), b).clicked() {
                    d.ask = Some(Ask::Undo);
                }
                if d.undoing {
                    crate::work::wait(ui, crate::work::Tone::Dups, "Putting them back …");
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if moved > 0
                    && d.undone.is_none()
                    && primary(ui, !d.undoing, "Open the duplicates folder")
                    && let Err(e) = cs_platform::open_in_file_manager(std::path::Path::new(d.target.trim()))
                {
                    d.error = Some(e.to_string());
                }
                if ui.add_enabled(!d.undoing, egui::Button::new("Check other folders")).clicked() {
                    d.reset();
                }
                if ui.add_enabled(!d.undoing, egui::Button::new(format!("{}  Back to Tools", icons::TOOLS))).clicked() {
                    d.reset();
                    app.go(crate::shell::Screen::Tools);
                }
            });
        });
    });
}

fn questions(d: &mut Dups, app: &mut App, ui: &mut egui::Ui) {
    let Some(a) = d.ask else { return };
    let ctx = ui.ctx().clone();
    let extras: usize = {
        let keep = d.chosen_keep();
        d.scan
            .as_ref()
            .map_or(0, |s| s.groups.iter().filter(|g| keep.contains_key(&g.hash)).map(|g| g.files.len() - 1).sum())
    };
    egui::Modal::new(egui::Id::unique("dups-ask")).show(&ctx, |ui| {
        ui.set_width(460.0);
        let (title, text, button) = match a {
            Ask::Trash => (
                format!("Put {} in the Recycle Bin?", plural(extras, "extra copy", "extra copies")),
                "The copy you chose to keep is never touched. You can get files back from the Recycle Bin.",
                "Put in Recycle Bin",
            ),
            Ask::Undo => ("Undo?".to_string(), "Put the moved copies back where they were?", "Undo"),
        };
        ui.label(RichText::new(title).font(bold(18.0)));
        ui.add_space(6.0);
        ui.label(text);
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            let b = egui::Button::new(RichText::new(format!("  {button}  ")).color(Color32::WHITE)).fill(colors::RED);
            if ui.add(b).clicked() {
                d.ask = None;
                match a {
                    Ask::Trash => d.start_resolve(app.data_root.join("journal"), &ctx),
                    Ask::Undo => d.start_undo(&ctx),
                }
            }
            if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                d.ask = None;
            }
        });
    });
}
