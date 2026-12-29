//! The one-time move of an older ChronoSort's files (AppData) into `ChronoSortData`, shown on Tools and at the
//! top of Settings while there is something to move. Every file is copied and checked before anything old is
//! deleted; live progress and Stop (running it again continues). Logic: `cs_app::migrate`.

use crate::shell::{bytes, card};
use crate::sortflow::plural;
use crate::{App, bold, colors, icons};
use cs_app::migrate::{Found, Report};
use egui::{Key, RichText, Stroke};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct MigratePrefs {
    /// "Not now" for good (the card stays in Settings).
    pub hide_offer: bool,
}

enum Msg {
    Found(Option<Found>),
    Progress(u64, u64, String),
    Done(Result<Report, String>),
}

pub struct Migrate {
    pub found: Option<Found>,
    looked: bool,
    remove_old: bool,
    remove_local: bool,
    ask: bool,
    progress: Option<(u64, u64, String)>,
    pub report: Option<Report>,
    error: Option<String>,
    cancel: Arc<AtomicBool>,
    pub prefs: MigratePrefs,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
}

impl Default for Migrate {
    fn default() -> Self {
        let (tx, rx) = channel();
        Self {
            found: None,
            looked: false,
            remove_old: true,
            remove_local: false,
            ask: false,
            progress: None,
            report: None,
            error: None,
            cancel: Arc::new(AtomicBool::new(false)),
            prefs: MigratePrefs::default(),
            tx,
            rx,
        }
    }
}

impl Migrate {
    pub fn busy(&self) -> bool {
        self.progress.is_some()
    }

    pub fn state_text(&self) -> String {
        format!(
            "migrate.found={:?} migrate.busy={} migrate.error={:?} migrate.report={:?}",
            self.found.as_ref().map(|f| (f.files.len(), f.bytes, f.people)),
            self.busy(),
            self.error,
            self.report.as_ref().map(|r| (r.copied, r.same, r.kept_old.len(), r.removed_old, r.stopped))
        )
    }

    /// Look for an older folder (on a thread; only reads).
    pub fn look(&mut self, ctx: &egui::Context) {
        self.looked = true;
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let f = cs_app::migrate::old_root().map(|r| cs_app::migrate::scan(&r)).filter(|f| !f.is_empty());
            let _ = tx.send(Msg::Found(f));
            ctx.request_repaint();
        });
    }

    /// Something to move, and the offer not hidden.
    pub fn offer(&self) -> bool {
        self.found.is_some() && !self.prefs.hide_offer && self.report.is_none()
    }

    /// Take finished work; true when a move just ended.
    pub fn poll(&mut self, ctx: &egui::Context) -> bool {
        let mut finished = false;
        for m in self.rx.try_iter().collect::<Vec<_>>() {
            match m {
                Msg::Found(f) => self.found = f,
                Msg::Progress(d, t, n) => self.progress = Some((d, t, n)),
                Msg::Done(r) => {
                    self.progress = None;
                    finished = true;
                    match r {
                        Ok(rep) => self.report = Some(rep),
                        Err(e) => self.error = Some(e),
                    }
                }
            }
        }
        if finished {
            self.look(ctx); // what is left (nothing, if it all moved)
        }
        finished
    }

    fn start(&mut self, data: PathBuf, ctx: &egui::Context) {
        let Some(f) = &self.found else { return };
        self.error = None;
        self.report = None;
        self.progress = Some((0, f.bytes, String::new()));
        self.cancel.store(false, Ordering::Relaxed);
        let (tx, ctx, old, cancel) = (self.tx.clone(), ctx.clone(), f.root.clone(), self.cancel.clone());
        let (rm_old, rm_local) = (self.remove_old, self.remove_local);
        std::thread::spawn(move || {
            let (tx2, c2) = (tx.clone(), ctx.clone());
            let last = std::sync::Mutex::new(Instant::now() - Duration::from_secs(1));
            let progress = move |d: u64, t: u64, n: &str| {
                if let Ok(mut l) = last.lock()
                    && (l.elapsed() > Duration::from_millis(100) || d == t)
                {
                    *l = Instant::now();
                    let _ = tx2.send(Msg::Progress(d, t, n.to_string()));
                    c2.request_repaint();
                }
            };
            let r = cs_app::migrate::run(&old, &data, rm_old, rm_local, &progress, &cancel);
            let _ = tx.send(Msg::Done(r));
            ctx.request_repaint();
        });
    }
}

/// The offer on Tools: a short card that opens Settings.
pub fn offer(app: &mut App, ui: &mut egui::Ui) -> bool {
    let Some(f) = app.migrate.found.clone().filter(|_| app.migrate.offer()) else { return false };
    let mut go = false;
    egui::Frame::new()
        .fill(colors::panel())
        .stroke(Stroke::new(1.5, colors::amber()))
        .corner_radius(10.0)
        .inner_margin(16.0)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(format!("{}  Move your earlier ChronoSort files here?", icons::FOLDER)).font(bold(16.0)));
            ui.label(
                RichText::new(format!(
                    "An older ChronoSort keeps {} in this PC's own folders ({}). ChronoSort now keeps everything in its \
                     own folder, so it travels with it.",
                    bytes(f.bytes),
                    what(&f)
                ))
                .color(colors::muted()),
            );
            ui.horizontal(|ui| {
                go = crate::shell::accent(ui, true, "Show me…");
                if ui.button("Not now").clicked() {
                    app.migrate.prefs.hide_offer = true;
                    crate::settings::save(&app.data_root, "migrate", &app.migrate.prefs);
                }
            });
        });
    ui.add_space(14.0);
    go
}

fn what(f: &Found) -> String {
    let mut w: Vec<String> = Vec::new();
    if !f.packs.is_empty() {
        w.push(format!("AI parts: {}", f.packs.join(", ")));
    }
    if f.people > 0 {
        w.push(plural(f.people, "named person", "named people"));
    }
    if f.tagged > 0 {
        w.push(plural(f.tagged, "tagged file", "tagged files"));
    }
    if w.is_empty() { "settings and logs".into() } else { w.join(" · ") }
}

/// The card at the top of Settings.
pub fn show(app: &mut App, ui: &mut egui::Ui) {
    let ctx = ui.ctx().clone();
    if !app.migrate.looked {
        app.migrate.look(&ctx);
    }
    let data = app.data_root.clone();
    let m = &mut app.migrate;
    if m.found.is_none() && m.report.is_none() && m.error.is_none() {
        return;
    }
    card(ui, |ui| {
        ui.label(RichText::new("Files of an older ChronoSort").font(bold(18.0)));
        if let Some(f) = m.found.clone() {
            ui.label(
                RichText::new(format!(
                    "An older ChronoSort keeps {} in {}: {}. ChronoSort now keeps everything in its own folder ({}), \
                     so it travels with it and nothing is left on the PC.",
                    bytes(f.bytes),
                    f.root.display(),
                    what(&f),
                    data.display()
                ))
                .color(colors::muted()),
            );
            let busy = m.busy();
            ui.add_enabled_ui(!busy, |ui| {
                ui.checkbox(
                    &mut m.remove_old,
                    "Then remove them from the PC's folders (only after every file was copied and checked)",
                );
                if f.local_bytes > 0 {
                    ui.checkbox(
                        &mut m.remove_local,
                        format!(
                            "Also remove the older app's thumbnails and browser profile ({}; thumbnails are made again)",
                            bytes(f.local_bytes)
                        ),
                    );
                }
            });
            ui.label(
                RichText::new(
                    "The older ChronoSort (the WebView2 app) will then not find these files any more; this app has \
                     all of them.",
                )
                .color(colors::muted())
                .small(),
            );
            if let Some((d, t, n)) = &m.progress {
                let note = format!("Copying and checking {n}");
                crate::work::strip(
                    ui,
                    "migrate",
                    &crate::work::Job {
                        tone: crate::work::Tone::Settings,
                        title: "",
                        note: &note,
                        done: *d,
                        total: *t,
                        unit: "",
                    },
                );
            }
            ui.horizontal(|ui| {
                if busy {
                    if ui.button(format!("{}  Stop", icons::STOP)).clicked() {
                        m.cancel.store(true, Ordering::Relaxed);
                    }
                } else if crate::shell::accent(ui, true, &format!("Move {} here…", bytes(f.bytes))) {
                    m.ask = true;
                }
            });
        }
        if let Some(e) = &m.error {
            ui.label(RichText::new(e).color(colors::red_text()));
        }
        if let Some(r) = &m.report {
            let head = if r.stopped {
                format!("Stopped after {} files. Run it again to continue.", r.copied)
            } else {
                format!(
                    "{}  {} copied and checked{}.",
                    icons::CHECK,
                    plural(r.copied, "file", "files"),
                    if r.same > 0 { format!(", {} were already here", r.same) } else { String::new() }
                )
            };
            ui.label(RichText::new(head).color(if r.stopped { colors::amber() } else { colors::green() }).strong());
            if r.removed_old {
                ui.label(RichText::new("The older folder was removed from the PC.").color(colors::green()));
            }
            if r.local_freed > 0 {
                ui.label(
                    RichText::new(format!("{} of older leftovers removed.", bytes(r.local_freed)))
                        .color(colors::green()),
                );
            }
            for n in &r.notes {
                ui.label(RichText::new(n).color(colors::muted()).small());
            }
            for (p, why) in &r.kept_old {
                ui.label(RichText::new(format!("Left where it was: {p} — {why}")).monospace().small());
            }
        }
    });
    ui.add_space(12.0);
    if m.ask {
        let Some(f) = m.found.clone() else {
            m.ask = false;
            return;
        };
        let mut yes = false;
        let mut no = false;
        egui::Modal::new(egui::Id::unique("migrate-ask")).show(&ctx, |ui| {
            ui.set_width(480.0);
            ui.label(RichText::new(format!("Move {} into ChronoSort's folder?", bytes(f.bytes))).font(bold(18.0)));
            ui.add_space(6.0);
            let after = if m.remove_old {
                "Afterwards the old copies are removed — but only if every file was copied and checked."
            } else {
                "The old copies stay where they are."
            };
            ui.label(format!(
                "Every file is copied to {} and checked against the original. {after} This takes a few minutes for \
                 large AI models; you can keep using ChronoSort meanwhile.",
                data.display()
            ));
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                let b =
                    egui::Button::new(RichText::new("  Move them  ").color(colors::on_accent())).fill(colors::accent());
                yes = ui.add(b).clicked();
                no = ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(Key::Escape));
            });
        });
        if yes {
            m.ask = false;
            m.start(data, &ctx);
        } else if no {
            m.ask = false;
        }
    }
}
