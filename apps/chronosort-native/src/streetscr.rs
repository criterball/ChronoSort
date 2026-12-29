//! "Streets on the map" in Settings: the regions that are here, and adding or removing one.

use crate::shell::{self, bytes, card};
use crate::{App, bold, colors, icons};
use cs_app::streetmap::{self, Region, Step};
use egui::{Key, RichText};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::mpsc::{Receiver, Sender, channel};

enum Msg {
    List(Result<Vec<Region>, String>),
    Size(Region, Result<(String, u64), String>),
    Step(Step),
    Done(Result<String, String>),
}

pub struct Streets {
    list: Option<Vec<Region>>,
    /// A question to the server is on its way.
    asking: bool,
    find: String,
    offer: Option<(Region, String, u64)>,
    remove: Option<(String, PathBuf)>,
    job: Option<(String, Step)>,
    note: Option<Result<String, String>>,
    stop: Arc<AtomicBool>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
}

impl Default for Streets {
    fn default() -> Self {
        let (tx, rx) = channel();
        Self {
            list: None,
            asking: false,
            find: String::new(),
            offer: None,
            remove: None,
            job: None,
            note: None,
            stop: Arc::default(),
            tx,
            rx,
        }
    }
}

impl Streets {
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    pub fn state_text(&self) -> String {
        format!(
            "streets={} streets.busy={} streets.regions={} streets.note={:?}",
            cs_map::streets::all().iter().map(|s| s.about.name.clone()).collect::<Vec<_>>().join(","),
            self.busy(),
            self.list.as_ref().map_or(0, Vec::len),
            self.note
        )
    }

    fn poll(&mut self) {
        for m in self.rx.try_iter() {
            match m {
                Msg::List(r) => {
                    self.asking = false;
                    match r {
                        Ok(l) => self.list = Some(l),
                        Err(e) => self.note = Some(Err(e)),
                    }
                }
                Msg::Size(region, r) => {
                    self.asking = false;
                    match r {
                        Ok((_, n)) if n > streetmap::MOST => {
                            self.note = Some(Err(format!(
                                "The map of {} is too big ({}). Please take a smaller part of it: type its name to find \
                                 the parts.",
                                region.name,
                                bytes(n)
                            )));
                        }
                        Ok((url, n)) => self.offer = Some((region, url, n)),
                        Err(e) => self.note = Some(Err(e)),
                    }
                }
                Msg::Step(s) => {
                    if let Some(j) = &mut self.job {
                        j.1 = s;
                    }
                }
                Msg::Done(r) => {
                    self.job = None;
                    self.note = Some(r);
                }
            }
        }
    }

    fn work(&self, ctx: &egui::Context, f: impl FnOnce(&Sender<Msg>, &egui::Context) -> Msg + Send + 'static) {
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let m = f(&tx, &ctx);
            let _ = tx.send(m);
            ctx.request_repaint();
        });
    }

    /// Download (`from` = address and size) or read a file, and make the streets.
    fn add(&mut self, app: &App, ctx: &egui::Context, name: String, from: Result<(String, u64), PathBuf>) {
        self.note = None;
        self.stop = Arc::default();
        self.job = Some((name.clone(), if from.is_ok() { Step::Download(0, 1) } else { Step::Convert(0.0) }));
        let (data, stop) = (app.data_root.clone(), self.stop.clone());
        self.work(ctx, move |tx, ctx| {
            let tx = std::sync::Mutex::new((tx.clone(), std::time::Instant::now()));
            let step = |s: Step| {
                if let Ok(mut t) = tx.lock()
                    && t.1.elapsed().as_millis() > 80
                {
                    t.1 = std::time::Instant::now();
                    let _ = t.0.send(Msg::Step(s));
                    ctx.request_repaint();
                }
            };
            let r = match &from {
                Ok((url, n)) => streetmap::add(&data, &name, (url, *n), &step, &stop),
                Err(file) => streetmap::add_file(&data, file, &name, &step, &stop),
            };
            Msg::Done(r.map(|a| format!("{} is ready: {} pieces of streets, {}.", a.name, a.streets, bytes(a.bytes))))
        });
    }
}

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    let mut s = std::mem::take(&mut app.streets);
    s.poll();
    let ctx = ui.ctx().clone();
    card(ui, |ui| {
        ui.label(RichText::new("Streets on the map").font(bold(18.0)));
        ui.label(
            RichText::new(
                "The built-in map shows towns and main roads. Add a region to see its streets too. It is downloaded \
                 once; after that the map works without internet.",
            )
            .color(colors::muted())
            .small(),
        );
        for a in cs_map::streets::all().iter().map(|a| a.about.clone()) {
            ui.horizontal(|ui| {
                ui.label(RichText::new(icons::CHECK).color(colors::green()));
                ui.label(RichText::new(&a.name).strong());
                ui.label(RichText::new(bytes(a.bytes)).color(colors::muted()));
                if ui.add_enabled(!s.busy(), egui::Button::new("Remove").small()).clicked() {
                    s.remove = Some((a.name.clone(), a.file.clone()));
                }
            });
        }
        if let Some((name, step)) = &s.job {
            let (title, done, total, unit) = match *step {
                Step::Download(a, b) => (format!("Downloading the map of {name}"), a, b, "bytes"),
                Step::Convert(f) => (format!("Getting the streets of {name}"), (f * 100.0) as u64, 100, "%"),
            };
            let note = if unit == "bytes" { format!("{} of {}", bytes(done), bytes(total)) } else { String::new() };
            ui.label(format!("{title} … {note}"));
            ui.add(egui::ProgressBar::new(done as f32 / total.max(1) as f32).show_percentage());
            if ui.button(format!("{}  Stop", icons::STOP)).clicked() {
                s.stop.store(true, SeqCst);
            }
        } else {
            find_region(app, &mut s, ui, &ctx);
        }
        match &s.note {
            Some(Ok(t)) => ui.label(RichText::new(t).color(colors::green())),
            Some(Err(t)) => ui.label(RichText::new(t).color(colors::red_text())),
            None => ui.label(""),
        };
        ui.label(
            RichText::new(
                "Street data © OpenStreetMap contributors, Open Database Licence (openstreetmap.org/copyright). \
                 Prepared by Geofabrik.",
            )
            .color(colors::muted())
            .small(),
        );
    });
    questions(app, &mut s, &ctx);
    app.streets = s;
}

fn find_region(app: &App, s: &mut Streets, ui: &mut egui::Ui, ctx: &egui::Context) {
    ui.horizontal(|ui| {
        if s.list.is_none() {
            let b = egui::Button::new(format!("{}  Add a region …", icons::DOWNLOADS));
            let tip = "Gets the list of regions from download.geofabrik.de";
            if ui.add_enabled(!s.asking, b).on_hover_text(tip).clicked() {
                s.asking = true;
                s.note = None;
                s.work(ctx, |_, _| Msg::List(streetmap::regions()));
            }
        } else {
            let hint = "Country or state, for example South Australia";
            ui.add(egui::TextEdit::singleline(&mut s.find).hint_text(hint).desired_width(360.0));
        }
        if ui.button("Use a file I already have …").on_hover_text("An OpenStreetMap file: .osm.pbf").clicked()
            && let Some(f) = rfd::FileDialog::new()
                .set_title("Choose an OpenStreetMap file")
                .add_filter("OpenStreetMap", &["pbf"])
                .pick_file()
        {
            let name = f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let name = name.trim_end_matches(".pbf").trim_end_matches(".osm").trim_end_matches("-latest").to_string();
            s.add(app, ctx, name, Err(f));
        }
        if s.asking {
            ui.spinner();
            ui.label(RichText::new("Asking the map server …").color(colors::muted()));
        }
    });
    let find = s.find.trim().to_lowercase();
    if find.is_empty() {
        return;
    }
    let Some(l) = &s.list else { return };
    let mut hits: Vec<&Region> =
        l.iter().filter(|r| r.name.to_lowercase().contains(&find) || r.inside.to_lowercase().contains(&find)).collect();
    // Names that begin with it first, then names that contain it, then parts of a country with that name.
    hits.sort_by_key(|r| {
        let n = r.name.to_lowercase();
        if n.starts_with(&find) {
            0
        } else if n.contains(&find) {
            1
        } else {
            2
        }
    });
    let mut want = None;
    egui::ScrollArea::vertical().id_salt("map-regions").max_height(220.0).auto_shrink([false, true]).show(ui, |ui| {
        for r in &hits {
            ui.horizontal(|ui| {
                if ui.add_enabled(!s.asking, egui::Button::new("Add …").small()).clicked() {
                    want = Some((*r).clone());
                }
                ui.label(RichText::new(&r.name).strong());
                ui.label(RichText::new(&r.inside).color(colors::muted()).small());
            });
        }
        if hits.is_empty() {
            ui.label(RichText::new("No region with this name.").color(colors::muted()));
        }
    });
    if let Some(r) = want {
        s.asking = true;
        s.note = None;
        s.work(ctx, move |_, _| {
            let n = streetmap::size(&r);
            Msg::Size(r, n)
        });
    }
}

fn questions(app: &App, s: &mut Streets, ctx: &egui::Context) {
    let (title, text, button) = if let Some((r, _, n)) = &s.offer {
        (
            format!("Download the map of {} ({})?", r.name, bytes(*n)),
            "It comes from Geofabrik in Germany (download.geofabrik.de). As with any website, that server sees your \
             internet address and which region you load. Nothing about you or your photos is sent. The download is \
             turned into a much smaller street map and then removed."
                .to_string(),
            "Download",
        )
    } else if let Some((name, _)) = &s.remove {
        (format!("Remove the streets of {name}?"), "You can download them again later.".into(), "Remove")
    } else {
        return;
    };
    let (mut yes, mut no) = (false, false);
    egui::Modal::new(egui::Id::unique("streets-ask")).show(ctx, |ui| {
        ui.set_width(480.0);
        ui.label(RichText::new(title).font(bold(18.0)));
        ui.add_space(6.0);
        ui.label(text);
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            yes = shell::accent(ui, true, button);
            no = ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(Key::Escape));
        });
    });
    if !yes && !no {
        return;
    }
    let (offer, remove) = (s.offer.take(), s.remove.take());
    if no {
        return;
    }
    if let Some((r, url, n)) = offer {
        s.find.clear();
        s.add(app, ctx, r.name, Ok((url, n)));
    } else if let Some((name, file)) = remove {
        s.note = Some(streetmap::remove(&app.data_root, &file).map(|()| format!("The streets of {name} are removed.")));
    }
}
