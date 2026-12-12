//! Settings, like the Tauri app's: text size, this computer and the local AI parts (download with progress and
//! Stop, use a file you already have, delete), the thumbnail cache (size limit, tidy, empty, make thumbnails in
//! advance), a copy on a USB stick, and the one-time move of an older ChronoSort's files. Everything is saved
//! in `ChronoSortData\settings\app.json`.
//!
//! Not moved over (yet): the colour themes and the font choice of the Tauri app — the native app has one dark
//! look and the built-in ChronoSort font.

use crate::shell::{self, bytes, card, chip, page};
use crate::sortflow::plural;
use crate::{App, bold, colors, icons};
use cs_ai::{Fit, PackStatus, Tier};
use egui::{Color32, Key, RichText, Stroke};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

/// Text sizes: (label, zoom).
pub const SIZES: [(&str, f32); 4] = [("Small", 0.9), ("Normal", 1.0), ("Large", 1.15), ("Extra large", 1.3)];
/// Cache limits in MB (0 = no limit).
const LIMITS: [(u64, &str); 6] =
    [(0, "no limit"), (500, "500 MB"), (1000, "1 GB"), (2000, "2 GB"), (5000, "5 GB"), (10000, "10 GB")];

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppPrefs {
    pub zoom: f32,
    pub cache_limit_mb: u64,
}

impl Default for AppPrefs {
    fn default() -> Self {
        Self { zoom: 1.0, cache_limit_mb: 2000 }
    }
}

enum Msg {
    Info(usize, u64),
    Removed(String),
    Progress(usize, usize, String),
    Prescanned(Result<cs_app::thumbcache::Prescan, String>),
}

/// The screen's own state (the AI state lives in the app: it outlives the screen).
pub struct SettingsScr {
    cache: Option<(usize, u64)>,
    note: Option<String>,
    folder: String,
    deep: bool,
    previews: bool,
    prescan: Option<(usize, usize, String)>,
    cancel: Arc<AtomicBool>,
    ask: Option<Ask>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
}

enum Ask {
    Empty,
    Download(String, String, u64),
    DownloadAll(Vec<(String, String)>, u64),
    Remove(String, String, bool, u64),
}

impl Default for SettingsScr {
    fn default() -> Self {
        let (tx, rx) = channel();
        Self {
            cache: None,
            note: None,
            folder: String::new(),
            deep: true,
            previews: false,
            prescan: None,
            cancel: Arc::new(AtomicBool::new(false)),
            ask: None,
            tx,
            rx,
        }
    }
}

impl SettingsScr {
    pub fn busy(&self) -> bool {
        self.prescan.is_some()
    }

    /// Fill in the folder for "Make thumbnails now" (right-click a folder).
    pub fn start_with(&mut self, folder: PathBuf) {
        if self.prescan.is_none() {
            self.folder = folder.display().to_string();
            self.note = Some("Choose the sizes below, then “Make thumbnails now”.".into());
        }
    }

    /// Count the thumbnails again (Settings was opened).
    pub fn refresh(&mut self) {
        if self.prescan.is_none() {
            self.cache = None;
        }
    }

    fn poll(&mut self) {
        for m in self.rx.try_iter().collect::<Vec<_>>() {
            match m {
                Msg::Info(n, b) => self.cache = Some((n, b)),
                Msg::Removed(t) => {
                    self.note = Some(t);
                    self.cache = None;
                }
                Msg::Progress(d, t, n) => self.prescan = Some((d, t, n)),
                Msg::Prescanned(r) => {
                    self.prescan = None;
                    self.cache = None;
                    self.note = Some(match r {
                        Ok(p) if p.photos == 0 => "There are no photos or videos in this folder.".into(),
                        Ok(p) => {
                            let mut s = if p.cancelled { "Stopped. ".to_string() } else { String::new() };
                            s += &format!(
                                "Thumbnails ready for {}",
                                plural(p.made, "photo or video", "photos and videos")
                            );
                            if p.failed > 0 {
                                s += &format!("; {} could not be read", p.failed);
                            }
                            s + "."
                        }
                        Err(e) => e,
                    });
                }
            }
        }
    }

    fn work(&self, ctx: &egui::Context, f: impl FnOnce() -> Msg + Send + 'static) {
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(f());
            ctx.request_repaint();
        });
    }
}

/// Remove the oldest thumbnails beyond the chosen limit (quietly, a little after start-up).
pub fn trim_later(cache: PathBuf, limit_mb: u64) {
    if limit_mb == 0 {
        return;
    }
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(15));
        let _ = cs_app::thumbcache::trim(&cache, limit_mb);
    });
}

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    let ctx = ui.ctx().clone();
    let mut s = std::mem::take(&mut app.settings_scr);
    s.poll();
    page(ui, "settings", 960.0, |ui| {
        ui.label(RichText::new("Settings").font(bold(26.0)));
        ui.add_space(10.0);
        text_size(app, ui);
        ui.add_space(12.0);
        crate::migrate::show(app, ui);
        computer(app, ui);
        ui.add_space(12.0);
        models(app, &mut s, ui);
        ui.add_space(12.0);
        thumbs(app, &mut s, ui, &ctx);
        ui.add_space(12.0);
        crate::usb::show(app, ui);
        ui.add_space(8.0);
        ui.label(
            RichText::new(format!(
                "Settings are saved automatically, in {} (inside the ChronoSort folder; nothing is written to the PC's \
                 own folders).",
                app.data_root.join("settings").display()
            ))
            .color(colors::MUTED)
            .small(),
        );
    });
    questions(app, &mut s, ui);
    app.settings_scr = s;
}

fn text_size(app: &mut App, ui: &mut egui::Ui) {
    card(ui, |ui| {
        ui.label(RichText::new("Text size").font(bold(18.0)));
        ui.horizontal(|ui| {
            for (k, (label, z)) in SIZES.iter().enumerate() {
                let on = (app.app_prefs.zoom - z).abs() < 0.01;
                let b = egui::Button::new(RichText::new(*label).size(13.0 + k as f32 * 2.5))
                    .fill(if on { colors::ACCENT.gamma_multiply(0.25) } else { colors::CELL })
                    .stroke(Stroke::new(1.0, if on { colors::ACCENT } else { colors::CELL_HOVER }));
                if ui.add(b).clicked() {
                    app.app_prefs.zoom = *z;
                    ui.ctx().set_zoom_factor(*z);
                    crate::settings::save(&app.data_root, "app", &app.app_prefs);
                }
            }
        });
        ui.label(
            RichText::new("Makes everything bigger, including buttons and pictures.").color(colors::MUTED).small(),
        );
    });
}

fn computer(app: &mut App, ui: &mut egui::Ui) {
    card(ui, |ui| {
        ui.label(RichText::new("This computer").font(bold(18.0)));
        let Some(o) = app.ai.overview.clone() else {
            match &app.ai.error {
                Some(e) => ui.label(RichText::new(e).color(colors::RED)),
                None => ui.label(RichText::new("Checking this computer…").color(colors::MUTED)),
            };
            return;
        };
        egui::Grid::new("pc").num_columns(2).spacing([16.0, 6.0]).show(ui, |ui| {
            ui.label(RichText::new("Memory (RAM)").color(colors::MUTED));
            ui.label(RichText::new(o.ram_bytes.map_or("unknown".into(), bytes)).strong());
            ui.end_row();
            if o.gpus.is_empty() {
                ui.label(RichText::new("Graphics").color(colors::MUTED));
                ui.label(RichText::new("no graphics card found").color(colors::MUTED));
                ui.end_row();
            }
            for g in &o.gpus {
                ui.label(RichText::new("Graphics").color(colors::MUTED));
                let mem = if g.integrated {
                    "built into the processor".to_string()
                } else if let Some(v) = g.vram_bytes.filter(|&v| v > 0) {
                    format!("{} graphics memory", bytes(v))
                } else {
                    "memory unknown".into()
                };
                ui.label(RichText::new(format!("{} · {mem}", g.name)).strong());
                ui.end_row();
            }
            ui.label(RichText::new("Processor threads").color(colors::MUTED));
            ui.label(RichText::new(std::thread::available_parallelism().map_or(1, |n| n.get()).to_string()).strong());
            ui.end_row();
            ui.label(RichText::new("ChronoSort").color(colors::MUTED));
            ui.label(
                RichText::new(format!("version {} · {}", env!("CARGO_PKG_VERSION"), cs_platform::platform_info().os))
                    .strong(),
            );
            ui.end_row();
        });
        let (level, what) = match o.assessment.tier {
            Tier::Max => ("Max", "the most accurate models"),
            Tier::Standard => ("Standard", "the standard models"),
            Tier::Light => ("Light", "the light models"),
            Tier::Metadata => ("Without AI", "dates from the files only"),
        };
        egui::Frame::new().fill(colors::CELL).corner_radius(6.0).inner_margin(10.0).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                egui::Frame::new()
                    .fill(colors::ACCENT)
                    .corner_radius(6.0)
                    .inner_margin(egui::Margin::symmetric(14, 8))
                    .show(ui, |ui| {
                        ui.label(RichText::new(level).font(bold(15.0)).color(Color32::WHITE));
                    });
                ui.vertical(|ui| {
                    ui.label(RichText::new(format!("Suggested AI level for this PC: {level} ({what})")).strong());
                    ui.label(RichText::new(&o.assessment.reason).color(colors::MUTED));
                });
            });
        });
    });
}

fn purpose_title(p: &str) -> &str {
    match p {
        "faces" => "Recognising faces",
        "engine" => "AI engine (the program that runs the photo-reading models)",
        "vision" => "Reading the photos (dates, handwriting, era)",
        "helper" => "Previews of more kinds of video",
        other => other,
    }
}

fn role_name(r: &str) -> &str {
    match r {
        "model" => "model file",
        "projector" => "vision add-on (mmproj)",
        "detector" => "face finder",
        "recogniser" => "face recogniser",
        "archive" => "program",
        other => other,
    }
}

fn models(app: &mut App, s: &mut SettingsScr, ui: &mut egui::Ui) {
    let Some(o) = app.ai.overview.clone() else { return };
    let ctx = ui.ctx().clone();
    let data = app.data_root.clone();
    let downloading = app.ai.busy.as_ref().map(|b| b.0.clone());
    card(ui, |ui| {
        ui.label(RichText::new("AI models").font(bold(18.0)));
        ui.label(
            RichText::new(
                "The AI runs on this PC; your photos and videos never leave it. A model only needs to be downloaded once.",
            )
            .color(colors::MUTED)
            .small(),
        );
        if let Some(n) = &app.ai.note {
            ui.label(RichText::new(n).color(colors::AMBER));
        }
        // Everything suggested for this PC that is still missing, smallest first.
        let mut missing: Vec<&cs_app::ai::PackView> =
            o.missing_recommended().into_iter().filter(|p| p.fit != Fit::TooBig).collect();
        missing.sort_by_key(|p| p.approx_bytes);
        if !missing.is_empty() {
            let total: u64 = missing.iter().map(|p| p.approx_bytes).sum();
            egui::Frame::new()
                .fill(colors::ACCENT.gamma_multiply(0.15))
                .stroke(Stroke::new(1.0, colors::ACCENT))
                .corner_radius(6.0)
                .inner_margin(10.0)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.set_width(ui.available_width() - 170.0);
                            ui.label(RichText::new("Get everything suggested for this PC").strong());
                            let names: Vec<&str> = missing.iter().map(|p| p.pack.name.as_str()).collect();
                            ui.label(
                                RichText::new(format!("{} — about {}", names.join(" · "), bytes(total)))
                                    .color(colors::MUTED)
                                    .small(),
                            );
                        });
                        if shell::accent(ui, downloading.is_none(), &format!("{}  Download all", icons::DOWNLOADS)) {
                            s.ask = Some(Ask::DownloadAll(
                                missing.iter().map(|p| (p.pack.id.clone(), p.pack.name.clone())).collect(),
                                total,
                            ));
                        }
                    });
                });
        }
        for purpose in ["faces", "engine", "vision", "helper"] {
            let mut packs: Vec<&cs_app::ai::PackView> = o.packs.iter().filter(|p| p.pack.purpose == purpose).collect();
            if packs.is_empty() {
                continue;
            }
            let rec = o.recommended.get(purpose).cloned();
            packs.sort_by_key(|p| rec.as_deref() != Some(p.pack.id.as_str()));
            ui.add_space(6.0);
            ui.label(RichText::new(purpose_title(purpose)).font(bold(15.0)));
            for p in packs {
                let is_rec = rec.as_deref() == Some(p.pack.id.as_str());
                pack_card(app, s, ui, p, is_rec, downloading.as_deref(), &data, &ctx);
            }
        }
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(
                    "Models come from Hugging Face, from the official publisher of each model; the AI engine from the \
                     official llama.cpp releases on GitHub. Every file is checked against its SHA-256 fingerprint before \
                     ChronoSort uses it. Models are stored in",
                )
                .color(colors::MUTED)
                .small(),
            );
            if ui.link(RichText::new(o.models_dir.display().to_string()).monospace().small()).clicked() {
                let _ = cs_platform::open_in_file_manager(&o.models_dir);
            }
            if let Some(f) = o.free_bytes {
                ui.label(RichText::new(format!("({} free).", bytes(f))).color(colors::MUTED).small());
            }
            ui.label(
                RichText::new("No internet on this PC? Copy the files from a USB stick and use “Use a file I have…”.")
                    .color(colors::MUTED)
                    .small(),
            );
        });
    });
}

#[allow(clippy::too_many_arguments)]
fn pack_card(
    app: &mut App,
    s: &mut SettingsScr,
    ui: &mut egui::Ui,
    p: &cs_app::ai::PackView,
    rec: bool,
    downloading: Option<&str>,
    data: &std::path::Path,
    ctx: &egui::Context,
) {
    let mine = downloading == Some(p.pack.id.as_str());
    egui::Frame::new()
        .stroke(Stroke::new(if rec { 1.5 } else { 1.0 }, if rec { colors::ACCENT } else { colors::CELL_HOVER }))
        .corner_radius(6.0)
        .inner_margin(12.0)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(&p.pack.name).font(bold(15.0)));
                if rec {
                    chip(ui, &format!("{}  Suggested for this PC", icons::STAR_FILLED), colors::ACCENT, None);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let (c, t) = match p.status {
                        PackStatus::Ready => (colors::GREEN, format!("{}  Ready", icons::CHECK)),
                        PackStatus::Partial => (colors::AMBER, "Some files still needed".to_string()),
                        PackStatus::Changed => (colors::RED, "A file was moved or changed".to_string()),
                        PackStatus::Missing => (colors::MUTED, "Not set up".to_string()),
                    };
                    chip(ui, &t, c, None);
                });
            });
            ui.label(RichText::new(&p.pack.description).small());
            ui.horizontal(|ui| {
                let (c, t) = match p.fit {
                    Fit::Cpu if p.pack.vram_gb == 0.0 => {
                        (colors::GREEN, "Runs on the processor (no graphics card needed)")
                    }
                    Fit::Gpu => (colors::GREEN, "Runs on your graphics card"),
                    Fit::Cpu => (colors::AMBER, "Runs on the processor (slower)"),
                    Fit::TooBig => (colors::RED, "Too big for this PC"),
                };
                chip(ui, t, c, None);
                ui.label(
                    RichText::new(format!("{} · licence {}", bytes(p.approx_bytes), p.pack.licence))
                        .color(colors::MUTED)
                        .small(),
                );
            });
            for f in &p.pack.files {
                ui.horizontal(|ui| {
                    ui.add_sized(
                        [150.0, 18.0],
                        egui::Label::new(RichText::new(role_name(&f.role)).color(colors::MUTED).small()),
                    );
                    match p.linked.get(&f.role) {
                        Some(path) => {
                            let w = (ui.available_width() - 130.0).max(80.0);
                            ui.add_sized(
                                [w, 18.0],
                                egui::Label::new(RichText::new(path.display().to_string()).monospace().small())
                                    .truncate(),
                            )
                            .on_hover_text(path.display().to_string());
                            if p.pack.unpack || p.verified.get(&f.role).copied().unwrap_or(false) {
                                chip(
                                    ui,
                                    &format!("{}  checked", icons::CHECK),
                                    colors::GREEN,
                                    Some("Size and SHA-256 fingerprint match the checked original"),
                                );
                            } else {
                                chip(
                                    ui,
                                    "your own copy",
                                    colors::AMBER,
                                    Some("Not byte-for-byte the checked file. It may still work."),
                                );
                            }
                        }
                        None => {
                            ui.label(RichText::new(&f.name).monospace().small().color(colors::MUTED));
                            if !p.pack.unpack
                                && ui
                                    .add_enabled(downloading.is_none(), egui::Button::new("Use a file I have…").small())
                                    .clicked()
                            {
                                let ext = f.name.rsplit('.').next().unwrap_or("").to_string();
                                if let Some(file) = rfd::FileDialog::new()
                                    .set_title(format!("Choose the {}: {}", role_name(&f.role), f.name))
                                    .add_filter(ext.clone(), &[ext.as_str()])
                                    .pick_file()
                                {
                                    app.ai.link(data, ctx, &p.pack.id, &f.role, file);
                                }
                            }
                        }
                    }
                });
            }
            if mine {
                let prog = app.ai.progress.clone();
                egui::Frame::new().fill(colors::CELL).corner_radius(6.0).inner_margin(8.0).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let frac =
                        prog.as_ref().map_or(0.0, |x| if x.total > 0 { x.done as f32 / x.total as f32 } else { 0.0 });
                    ui.add(egui::ProgressBar::new(frac).animate(prog.is_none()).desired_height(10.0));
                    ui.horizontal(|ui| {
                        let t = match &prog {
                            None => "Connecting to the download server…".to_string(),
                            Some(x) if x.phase == "check" => {
                                format!(
                                    "Checking file {} of {}… {}%",
                                    x.index + 1,
                                    x.files,
                                    crate::aistate::pct(x.done, x.total)
                                )
                            }
                            Some(x) => {
                                let mut t = format!(
                                    "Downloading file {} of {}: {} of {} ({}%)",
                                    x.index + 1,
                                    x.files,
                                    bytes(x.done),
                                    bytes(x.total),
                                    crate::aistate::pct(x.done, x.total)
                                );
                                if let Some(l) = app.ai.time_left() {
                                    t += &format!(" · {l}");
                                }
                                t
                            }
                        };
                        ui.vertical(|ui| {
                            ui.label(RichText::new(t).small());
                            ui.label(
                                RichText::new(
                                    "You can use the rest of ChronoSort meanwhile; the download keeps going.",
                                )
                                .color(colors::MUTED)
                                .small(),
                            );
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button(format!("{}  Stop", icons::STOP)).clicked() {
                                app.ai.cancel();
                            }
                        });
                    });
                });
            }
            ui.horizontal(|ui| {
                let to_get: u64 = p
                    .pack
                    .files
                    .iter()
                    .filter(|f| !p.verified.get(&f.role).copied().unwrap_or(false))
                    .map(|f| f.bytes.unwrap_or(0))
                    .sum();
                if to_get > 0 && p.downloadable && !mine {
                    let label = if to_get < p.approx_bytes {
                        format!("{}  Download the checked missing part ({})", icons::DOWNLOADS, bytes(to_get))
                    } else {
                        format!("{}  Download ({})", icons::DOWNLOADS, bytes(to_get))
                    };
                    let ok = downloading.is_none() && p.fit != Fit::TooBig;
                    let clicked = if rec {
                        shell::accent(ui, ok, &label)
                    } else {
                        ui.add_enabled(ok, egui::Button::new(label)).clicked()
                    };
                    if clicked {
                        if to_get > 500 * 1024 * 1024 {
                            s.ask = Some(Ask::Download(p.pack.id.clone(), p.pack.name.clone(), to_get));
                        } else {
                            app.ai.download(data, ctx, &p.pack.id, &p.pack.name);
                        }
                    }
                    if downloading.is_some() && !mine {
                        ui.label(RichText::new("another download is running").color(colors::MUTED).small());
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if p.status != PackStatus::Missing && !mine {
                        let t = if p.owns_files { "Delete downloaded files" } else { "Forget this model" };
                        if ui.small_button(t).clicked() {
                            s.ask =
                                Some(Ask::Remove(p.pack.id.clone(), p.pack.name.clone(), p.owns_files, p.approx_bytes));
                        }
                    }
                });
            });
        });
    ui.add_space(6.0);
}

fn thumbs(app: &mut App, s: &mut SettingsScr, ui: &mut egui::Ui, ctx: &egui::Context) {
    let dir = app.loader_cache();
    if s.cache.is_none() && s.prescan.is_none() {
        s.cache = Some((0, 0)); // asked; the real numbers follow
        let d = dir.clone();
        s.work(ctx, move || {
            let (n, b) = cs_app::thumbcache::info(&d);
            Msg::Info(n, b)
        });
    }
    card(ui, |ui| {
        ui.label(RichText::new("Thumbnails").font(bold(18.0)));
        ui.label(
            RichText::new(
                "ChronoSort keeps small copies of your photos so folders open quickly. They are only copies — removing \
                 them never touches a photo.",
            )
            .color(colors::MUTED),
        );
        if let Some((n, b)) = s.cache {
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("{} · {}", plural(n, "thumbnail", "thumbnails"), bytes(b))).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Show the folder").clicked() {
                        let _ = cs_platform::open_in_file_manager(&dir);
                    }
                });
            });
        }
        ui.label(RichText::new(dir.display().to_string()).monospace().small().color(colors::MUTED));
        ui.label(
            RichText::new(format!(
                "{}  Kept next to ChronoSort, so they travel with it (for example on a USB stick).",
                icons::CHECK
            ))
            .color(colors::GREEN)
            .small(),
        );
        ui.horizontal_wrapped(|ui| {
            ui.label("Keep the cache under");
            let cur = app.app_prefs.cache_limit_mb;
            let label = LIMITS.iter().find(|l| l.0 == cur).map_or("2 GB", |l| l.1);
            let mut pick = None;
            egui::ComboBox::from_id_salt("cache-limit").selected_text(label).show_ui(ui, |ui| {
                for (v, t) in LIMITS {
                    if ui.selectable_label(cur == v, t).clicked() {
                        pick = Some(v);
                    }
                }
            });
            let busy = s.busy();
            if ui.add_enabled(!busy, egui::Button::new("Tidy up now")).clicked() || pick.is_some_and(|v| v > 0) {
                let (d, lim) = (dir.clone(), pick.unwrap_or(cur).max(1));
                s.work(ctx, move || {
                    let (n, b) = cs_app::thumbcache::trim(&d, if lim == 0 { u64::MAX / (1 << 21) } else { lim });
                    Msg::Removed(if n > 0 {
                        format!("{} removed ({}).", plural(n, "old thumbnail", "old thumbnails"), bytes(b))
                    } else {
                        "The cache is within the limit; nothing to remove.".into()
                    })
                });
            }
            if ui.add_enabled(!busy, egui::Button::new("Empty the cache…")).clicked() {
                s.ask = Some(Ask::Empty);
            }
            if let Some(v) = pick {
                app.app_prefs.cache_limit_mb = v;
                crate::settings::save(&app.data_root, "app", &app.app_prefs);
            }
        });
        ui.label(
            RichText::new(
                "When it grows past this, the thumbnails you have not looked at for the longest time are removed.",
            )
            .color(colors::MUTED)
            .small(),
        );
        ui.add_space(6.0);
        ui.label(RichText::new("Make thumbnails in advance").font(bold(15.0)));
        ui.label(
            RichText::new(
                "For a big photo collection: make all thumbnails now (for example overnight), so every folder opens \
                 instantly later.",
            )
            .color(colors::MUTED)
            .small(),
        );
        let busy = s.busy();
        ui.add_enabled_ui(!busy, |ui| {
            shell::folder_row(ui, "prescan-folder", &mut s.folder, "Which folder should get its thumbnails now?");
            ui.checkbox(&mut s.deep, "Include all sub-folders");
            ui.checkbox(&mut s.previews, "Also the large previews for full-screen viewing (uses more room)");
        });
        if let Some((d, t, n)) = &s.prescan {
            let f = if *t > 0 { *d as f32 / *t as f32 } else { 0.0 };
            ui.add(egui::ProgressBar::new(f).animate(*t == 0).desired_height(10.0));
            let txt = if *t > 0 { format!("{d} of {t} · {n}") } else { n.clone() };
            ui.label(RichText::new(txt).color(colors::MUTED).small());
        }
        if let Some(n) = &s.note {
            ui.label(RichText::new(n).color(colors::GREEN).small());
        }
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if shell::accent(ui, !busy && !s.folder.trim().is_empty(), "Make thumbnails now") {
                    s.note = None;
                    s.prescan = Some((0, 0, "Looking for photos…".into()));
                    s.cancel.store(false, Ordering::SeqCst);
                    let (tx, c, d, root, deep, cancel) = (
                        s.tx.clone(),
                        ctx.clone(),
                        dir.clone(),
                        PathBuf::from(s.folder.trim()),
                        s.deep,
                        s.cancel.clone(),
                    );
                    let sizes: Vec<u32> = if s.previews { vec![320, 640, 1280] } else { vec![320, 640] };
                    std::thread::spawn(move || {
                        let (tx2, c2) = (tx.clone(), c.clone());
                        let last = std::sync::Mutex::new(Instant::now() - Duration::from_secs(1));
                        let progress = move |dn: usize, t: usize, n: &str| {
                            if let Ok(mut l) = last.lock()
                                && (l.elapsed() > Duration::from_millis(80) || dn == t)
                            {
                                *l = Instant::now();
                                let _ = tx2.send(Msg::Progress(dn, t, n.to_string()));
                                c2.request_repaint();
                            }
                        };
                        let r = cs_app::thumbcache::prescan(&d, &root, deep, &sizes, &progress, &cancel);
                        let _ = tx.send(Msg::Prescanned(r));
                        c.request_repaint();
                    });
                }
                if busy && ui.button(format!("{}  Stop", icons::STOP)).clicked() {
                    s.cancel.store(true, Ordering::SeqCst);
                }
            });
        });
    });
}

fn questions(app: &mut App, s: &mut SettingsScr, ui: &mut egui::Ui) {
    let Some(a) = &s.ask else { return };
    let ctx = ui.ctx().clone();
    let (title, text, button) = match a {
        Ask::Empty => (
            "Empty the thumbnail cache?".to_string(),
            "Your photos are not touched; the thumbnails are made again when you look at a folder (that takes a moment \
             the first time)."
                .to_string(),
            "Remove them",
        ),
        Ask::Download(_, name, n) => (
            format!("Download “{name}” ({})?", bytes(*n)),
            "Only the model or program is downloaded; nothing about you or your photos is sent. Each file is checked \
             against its fingerprint before it is used. You can stop and continue later."
                .to_string(),
            "Download",
        ),
        Ask::DownloadAll(list, n) => (
            format!("Download everything suggested for this PC ({})?", bytes(*n)),
            format!(
                "{}\n\nOnly the models and the AI engine are downloaded; nothing about you or your photos is sent. \
                 Every file is checked before it is used. You can stop at any time and continue later.",
                list.iter().map(|(_, n)| format!("•  {n}")).collect::<Vec<_>>().join("\n")
            ),
            "Download",
        ),
        Ask::Remove(_, name, ours, n) => {
            if *ours {
                (
                    format!("Delete the downloaded files of “{name}”?"),
                    format!("{} are freed. You can download them again later.", bytes(*n)),
                    "Delete",
                )
            } else {
                (format!("Forget where “{name}” is?"), "Your model files themselves are not deleted.".to_string(), "Forget")
            }
        }
    };
    let mut yes = false;
    let mut no = false;
    egui::Modal::new(egui::Id::unique("settings-ask")).show(&ctx, |ui| {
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
    if no {
        s.ask = None;
        return;
    }
    if !yes {
        return;
    }
    let data = app.data_root.clone();
    match s.ask.take() {
        Some(Ask::Empty) => {
            let d = app.loader_cache();
            s.work(&ctx, move || {
                let (n, b) = cs_app::thumbcache::clear(&d);
                Msg::Removed(format!("{} removed ({}).", plural(n, "thumbnail", "thumbnails"), bytes(b)))
            });
        }
        Some(Ask::Download(id, name, _)) => app.ai.download(&data, &ctx, &id, &name),
        Some(Ask::DownloadAll(list, _)) => app.ai.download_many(&data, &ctx, list),
        Some(Ask::Remove(id, _, ours, _)) => app.ai.remove(&data, &ctx, &id, ours),
        None => {}
    }
}
