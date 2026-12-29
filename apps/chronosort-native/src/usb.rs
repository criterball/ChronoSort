//! Take ChronoSort with you (Settings): a ready-to-use copy on a USB stick, optionally with the AI models and
//! the people named, with live progress. Logic: `cs_app::portable`.

use crate::shell::{self, bytes, card};
use crate::sortflow::plural;
use crate::{App, bold, colors};
use egui::RichText;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

enum Msg {
    Info(cs_app::portable::Info),
    Progress(u64, u64, String),
    Done(Result<cs_app::portable::Report, String>),
}

pub struct Usb {
    target: String,
    models: bool,
    people: bool,
    info: Option<cs_app::portable::Info>,
    asked: bool,
    progress: Option<(u64, u64, String)>,
    report: Option<cs_app::portable::Report>,
    error: Option<String>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
}

impl Default for Usb {
    fn default() -> Self {
        let (tx, rx) = channel();
        Self {
            target: String::new(),
            models: true,
            people: false,
            info: None,
            asked: false,
            progress: None,
            report: None,
            error: None,
            tx,
            rx,
        }
    }
}

impl Usb {
    pub fn busy(&self) -> bool {
        self.progress.is_some()
    }

    /// Measure the models and people again (Settings was opened).
    pub fn refresh(&mut self) {
        self.asked = false;
    }

    pub fn state_text(&self) -> String {
        format!(
            "usb.busy={} usb.error={:?} usb.done={:?}",
            self.busy(),
            self.error,
            self.report.as_ref().map(|r| (r.files, r.folder.display().to_string()))
        )
    }

    fn poll(&mut self) {
        for m in self.rx.try_iter().collect::<Vec<_>>() {
            match m {
                Msg::Info(i) => self.info = Some(i),
                Msg::Progress(d, t, f) => self.progress = Some((d, t, f)),
                Msg::Done(r) => {
                    self.progress = None;
                    match r {
                        Ok(rep) => self.report = Some(rep),
                        Err(e) => self.error = Some(e),
                    }
                }
            }
        }
    }

    fn start(&mut self, data: PathBuf, ctx: &egui::Context) {
        self.error = None;
        self.report = None;
        self.progress = Some((0, 0, String::new()));
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        let (target, models, people) = (PathBuf::from(self.target.trim()), self.models, self.people);
        std::thread::spawn(move || {
            let program = std::env::current_exe().ok().and_then(|e| e.parent().map(PathBuf::from)).unwrap_or_default();
            let (tx2, c2) = (tx.clone(), ctx.clone());
            let last = std::sync::Mutex::new(Instant::now() - Duration::from_secs(1));
            let progress = move |d: u64, t: u64, f: &str| {
                if let Ok(mut l) = last.lock()
                    && (l.elapsed() > Duration::from_millis(80) || d == t)
                {
                    *l = Instant::now();
                    let _ = tx2.send(Msg::Progress(d, t, f.to_string()));
                    c2.request_repaint();
                }
            };
            let r = cs_app::portable::make(&program, &data, &target, models, people, &progress);
            let _ = tx.send(Msg::Done(r));
            ctx.request_repaint();
        });
    }
}

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    let ctx = ui.ctx().clone();
    let data = app.data_root.clone();
    let u = &mut app.usb;
    u.poll();
    if !u.asked {
        u.asked = true;
        let (tx, d, c) = (u.tx.clone(), data.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Info(cs_app::portable::info(&d)));
            c.request_repaint();
        });
    }
    card(ui, |ui| {
        ui.label(RichText::new("Take ChronoSort with you (USB stick)").font(bold(18.0)));
        ui.label(
            RichText::new(
                "Puts a copy of ChronoSort on a USB stick that runs on other Windows 10/11 PCs without installing \
                 anything. On each PC it checks the memory and graphics card again and uses the AI only if the PC can \
                 handle it.",
            )
            .color(colors::muted()),
        );
        let busy = u.busy();
        ui.add_enabled_ui(!busy, |ui| {
            shell::folder_row(ui, "usb-target", &mut u.target, "Choose the USB stick (or a folder on it)");
            let mb = u.info.as_ref().map(|i| format!(" ({})", bytes(i.models_bytes))).unwrap_or_default();
            ui.checkbox(
                &mut u.models,
                format!("Take the AI models along{mb} — otherwise download them again on the stick when needed"),
            );
            let n = u.info.as_ref().map_or(0, |i| i.people);
            ui.add_enabled(
                n > 0,
                egui::Checkbox::new(
                    &mut u.people,
                    format!(
                        "Take the people I named along ({}) — their names and face fingerprints; keep the stick safe",
                        plural(n, "person", "people")
                    ),
                ),
            );
        });
        if let Some((d, t, f)) = &u.progress {
            let note = if *t > 0 { format!("Copying {f}") } else { "Getting ready …".into() };
            crate::work::strip(
                ui,
                "usb",
                &crate::work::Job {
                    tone: crate::work::Tone::Browse,
                    title: "",
                    note: &note,
                    done: *d,
                    total: *t,
                    unit: "",
                },
            );
        }
        if let Some(e) = &u.error {
            ui.label(RichText::new(e).color(colors::red_text()));
        }
        if let Some(r) = &u.report {
            ui.label(
                RichText::new(format!(
                    "{}  Done: ChronoSort is in {}. On another PC, open that folder and double-click {}.",
                    crate::icons::CHECK,
                    r.folder.display(),
                    std::env::current_exe()
                        .ok()
                        .and_then(|e| Some(e.file_name()?.to_string_lossy().into_owned()))
                        .unwrap_or_default()
                ))
                .color(colors::green())
                .strong(),
            );
            for n in &r.notes {
                ui.label(RichText::new(n).color(colors::muted()).small());
            }
        }
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("USB 3 sticks are much faster; the large AI model then loads in under a minute.")
                    .color(colors::muted())
                    .small(),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if shell::accent(ui, !busy && !u.target.trim().is_empty(), "Copy to the stick") {
                    u.start(data.clone(), &ctx);
                }
                if let Some(r) = &u.report
                    && ui.button("Open the folder").clicked()
                {
                    let _ = cs_platform::open_in_file_manager(&r.folder);
                }
            });
        });
    });
}
