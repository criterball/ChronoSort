//! The local AI parts as the app sees them: the overview (hardware check + every pack), read on a worker
//! thread, and the one download that may run (live progress, time left, Stop; resumable). Settings shows it,
//! Home offers the missing parts, the header shows the download chip, and closing warns while it runs.

use cs_app::ai::{self, ModelProgress, Overview};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Instant;

enum Msg {
    Overview(Result<Overview, String>),
    Progress(ModelProgress),
    /// A download, link or delete finished (the overview is read again after it).
    Done(Result<String, String>),
}

pub struct AiState {
    pub overview: Option<Overview>,
    pub loading: bool,
    pub error: Option<String>,
    /// A message after the last action ("Ready", "Stopped …").
    pub note: Option<String>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    /// Pack being downloaded / checked, and its name.
    pub busy: Option<(String, String)>,
    pub progress: Option<ModelProgress>,
    /// Speed estimate: (when, bytes) at the start of the current file.
    started: Option<(Instant, u64, usize)>,
    cancel: Arc<AtomicBool>,
    /// "Download all": the packs still to fetch after the current one.
    queue: Vec<(String, String)>,
}

impl AiState {
    pub fn new() -> Self {
        let (tx, rx) = channel();
        Self {
            overview: None,
            loading: false,
            error: None,
            note: None,
            tx,
            rx,
            busy: None,
            progress: None,
            started: None,
            cancel: Arc::new(AtomicBool::new(false)),
            queue: Vec::new(),
        }
    }

    /// Read the overview again (on a thread; the hardware check takes a moment).
    pub fn refresh(&mut self, data: &Path, ctx: &egui::Context) {
        if self.loading {
            return;
        }
        self.loading = true;
        let tx = self.tx.clone();
        let data = data.to_path_buf();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Overview(ai::overview(&data)));
            ctx.request_repaint();
        });
    }

    pub fn poll(&mut self, data: &Path, ctx: &egui::Context) {
        let mut again = false;
        let msgs: Vec<Msg> = self.rx.try_iter().collect();
        for m in msgs {
            match m {
                Msg::Overview(r) => {
                    self.loading = false;
                    match r {
                        Ok(o) => {
                            self.overview = Some(o);
                            self.error = None;
                        }
                        Err(e) => self.error = Some(e),
                    }
                }
                Msg::Progress(p) => {
                    if self.started.is_none_or(|(_, _, i)| i != p.index) || p.phase == "check" {
                        self.started = Some((Instant::now(), p.done, p.index));
                    }
                    self.progress = Some(p);
                }
                Msg::Done(r) => {
                    self.busy = None;
                    self.progress = None;
                    self.started = None;
                    match r {
                        Ok(n) => {
                            self.note = Some(n);
                            // "Download all": go on with the next one.
                            if !self.queue.is_empty() {
                                let (id, name) = self.queue.remove(0);
                                self.download(data, ctx, &id, &name);
                            }
                        }
                        Err(e) => {
                            self.note = Some(e);
                            self.queue.clear(); // stop on the first failure or Stop
                        }
                    }
                    again = true;
                }
            }
        }
        if again {
            self.refresh(data, ctx);
        }
    }

    /// Name of the pack being downloaded, if one is.
    pub fn downloading(&self) -> Option<&str> {
        self.busy
            .as_ref()
            .filter(|_| self.progress.as_ref().is_none_or(|p| p.phase == "download"))
            .map(|b| b.1.as_str())
    }

    pub fn cancel(&mut self) {
        self.queue.clear();
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// Start downloading `pack` (one at a time).
    pub fn download(&mut self, data: &Path, ctx: &egui::Context, pack: &str, name: &str) {
        if self.busy.is_some() {
            self.note = Some("Another model is downloading. Please wait or stop it.".into());
            return;
        }
        self.busy = Some((pack.to_string(), name.to_string()));
        self.note = None;
        let tx = self.tx.clone();
        let (data, ctx, pack, name) = (data.to_path_buf(), ctx.clone(), pack.to_string(), name.to_string());
        let cancel = self.cancel.clone();
        std::thread::spawn(move || {
            let c2 = ctx.clone();
            let tx2 = tx.clone();
            let emit = move |p: ModelProgress| {
                let _ = tx2.send(Msg::Progress(p));
                c2.request_repaint();
            };
            let r = ai::download(&data, &pack, &emit, &cancel).map(|_| format!("{name} is ready.")).map_err(|e| {
                if cancel.load(Ordering::Relaxed) {
                    format!("The download of {name} was stopped. Click Download again to continue where it stopped.")
                } else {
                    format!("{name}: {e}")
                }
            });
            let _ = tx.send(Msg::Done(r));
            ctx.request_repaint();
        });
    }

    /// Download these packs one after another.
    pub fn download_many(&mut self, data: &Path, ctx: &egui::Context, mut list: Vec<(String, String)>) {
        if list.is_empty() || self.busy.is_some() {
            return;
        }
        let (id, name) = list.remove(0);
        self.queue = list;
        self.download(data, ctx, &id, &name);
    }

    /// Link a file the user already has (it is checked: size + checksum).
    pub fn link(&mut self, data: &Path, ctx: &egui::Context, pack: &str, role: &str, file: PathBuf) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some((pack.to_string(), "the model file".into()));
        let tx = self.tx.clone();
        let (data, ctx, pack, role) = (data.to_path_buf(), ctx.clone(), pack.to_string(), role.to_string());
        std::thread::spawn(move || {
            let c2 = ctx.clone();
            let tx2 = tx.clone();
            let emit = move |p: ModelProgress| {
                let _ = tx2.send(Msg::Progress(p));
                c2.request_repaint();
            };
            let r = ai::link_file(&data, &pack, &role, &file, &emit).map(|_| "The file was checked and linked.".into());
            let _ = tx.send(Msg::Done(r));
            ctx.request_repaint();
        });
    }

    /// Delete ChronoSort's own files of a pack, or only forget the link (`files_too` false).
    pub fn remove(&mut self, data: &Path, ctx: &egui::Context, pack: &str, files_too: bool) {
        if self.busy.as_ref().is_some_and(|b| b.0 == pack) {
            self.note = Some("Stop the download first.".into());
            return;
        }
        let r = if files_too { ai::delete_files(data, pack) } else { ai::unlink(data, pack) };
        self.note = Some(match r {
            Ok(()) if files_too => "The files were deleted.".into(),
            Ok(()) => "ChronoSort no longer uses that file (the file itself was not touched).".into(),
            Err(e) => e,
        });
        self.refresh(data, ctx);
    }

    /// The header chip while something downloads or is checked.
    pub fn chip_text(&self) -> Option<String> {
        self.busy.as_ref()?;
        let p = self.progress.as_ref();
        Some(match p {
            Some(p) if p.phase == "check" => format!("Checking the download… {}%", pct(p.done, p.total)),
            Some(p) if p.total > 0 => {
                let mut s = format!("Downloading AI model {}%", pct(p.done, p.total));
                if p.files > 1 {
                    s += &format!(" (file {} of {})", p.index + 1, p.files);
                }
                if let Some(t) = self.time_left() {
                    s += &format!(" · {t}");
                }
                s
            }
            _ => "Starting the download…".into(),
        })
    }

    /// The header chip in few words: "⬇ 19% · 3 min" (the whole text is its tooltip).
    pub fn chip_short(&self) -> String {
        let p = self.progress.as_ref();
        let pc = p.map_or(0, |p| pct(p.done, p.total));
        match p {
            Some(p) if p.phase == "check" => format!("{}  Checking {pc}%", crate::icons::CHECK),
            Some(_) => {
                let left = self.time_left().map(|t| {
                    let t = t.replace("about ", "").replace(" left", "");
                    format!(" · {}", if t.starts_with("less") { "< 1 min".into() } else { t })
                });
                format!("{}  {pc}%{}", crate::icons::DOWNLOADS, left.unwrap_or_default())
            }
            None => format!("{}  Starting…", crate::icons::DOWNLOADS),
        }
    }

    /// "about 3 min left", from the speed of the current file.
    pub fn time_left(&self) -> Option<String> {
        let p = self.progress.as_ref()?;
        let (t0, b0, _) = self.started?;
        let secs = t0.elapsed().as_secs_f64();
        let got = p.done.saturating_sub(b0) as f64;
        if secs < 3.0 || got <= 0.0 || p.total <= p.done {
            return None;
        }
        let left = (p.total - p.done) as f64 / (got / secs);
        Some(if left < 60.0 {
            "less than a minute left".into()
        } else if left < 3600.0 {
            format!("about {} min left", (left / 60.0).ceil() as u64)
        } else {
            format!("about {:.1} h left", left / 3600.0)
        })
    }
}

pub fn pct(done: u64, total: u64) -> u64 {
    (done * 100).checked_div(total).unwrap_or(0)
}
