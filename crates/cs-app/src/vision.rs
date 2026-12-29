//! "Ask the AI": the local vision model estimates the year of uncertain photos. The engine (llama-server, see
//! cs-vision) is started on first use, listens on 127.0.0.1 only and runs offline; `stop` ends it (also on
//! exit). Its answer is only a suggestion shown next to the photo: the user decides. Moved from the Tauri
//! app's `vision.rs` (2026-11-28).

use crate::{Res, err};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// Longest side of the picture the model gets (more costs time, not accuracy).
const MODEL_SIDE: u32 = 896;
/// A recognition this alike is trusted for the "not before" rule (weaker matches were seen to be wrong).
const SURE: f32 = 0.5;

#[derive(Default)]
pub struct Vision {
    engine: Mutex<Option<(String, cs_vision::Engine)>>,
    pub cancel: AtomicBool,
}

/// A named person with a birth year recognised in the photo: it cannot be older than the youngest of them.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct PresentPerson {
    pub name: String,
    pub born: i16,
}

#[derive(Clone, Debug)]
pub struct DateResult {
    pub rel: String,
    pub guess: Result<cs_vision::DateGuess, String>,
    pub people: Vec<PresentPerson>,
    pub done: usize,
    pub total: usize,
}

pub enum Status {
    /// Loading the model into memory (up to a minute).
    Starting,
    Running,
}

struct BirthCheck {
    models: cs_faces::FaceModels,
    /// Everyone named, also without a birth year: a face that could be either of two people counts for neither.
    known: Vec<cs_db::KnownPerson>,
    born: std::collections::HashMap<i64, i16>,
}

fn birth_check(data: &Path) -> Option<BirthCheck> {
    let db = crate::people::people_db(data).ok()?;
    let born: std::collections::HashMap<i64, i16> =
        db.people().ok()?.into_iter().filter_map(|p| p.birth_year.map(|y| (p.id, y))).collect();
    if born.is_empty() {
        return None;
    }
    let known = db.all_samples().ok()?;
    if !known.iter().any(|k| born.contains_key(&k.0)) {
        return None;
    }
    let models = crate::people::load_models(data).ok()?;
    Some(BirthCheck { models, known, born })
}

impl BirthCheck {
    fn present(&self, img: &image::RgbImage) -> Vec<PresentPerson> {
        let Ok(faces) = self.models.detect(img, cs_faces::MIN_SCORE) else { return vec![] };
        let mut out: Vec<PresentPerson> = vec![];
        for f in faces.iter().filter(|f| f.bbox[2].min(f.bbox[3]) >= cs_faces::folder::MIN_FACE_PX) {
            let Ok(e) = self.models.embed(img, f) else { continue };
            if let Some(i) = crate::people::clearly(&e, &self.known, SURE)
                && let (id, name, _) = &self.known[i]
                && let Some(&born) = self.born.get(id)
                && !out.iter().any(|p| p.name == *name)
            {
                out.push(PresentPerson { name: name.clone(), born });
            }
        }
        out
    }
}

/// The vision pack and engine to use: the recommended ready pack for this PC, else any ready one; the GPU
/// engine when there is a usable graphics card.
fn pick(data: &Path) -> Res<(cs_vision::EngineFilesOwned, bool, String)> {
    let cat = cs_ai::catalogue();
    let linked = cs_ai::Linked::load(&crate::ai::models_json(data)).map_err(err)?;
    let hw = cs_ai::Hardware::detect();
    let tier = cs_ai::assess(&hw).tier;
    let ready =
        |id: &str| cat.packs.iter().find(|p| p.id == id).is_some_and(|p| linked.status(p) == cs_ai::PackStatus::Ready);
    let rec = cs_ai::recommend(&cat, tier, &ready);
    let vision = rec
        .get("vision")
        .filter(|id| ready(id))
        .cloned()
        .or_else(|| {
            cat.packs.iter().filter(|p| p.purpose == "vision" && ready(&p.id)).map(|p| p.id.clone()).next_back()
        })
        .ok_or(
            "No AI model for pictures is set up yet. Open Settings → AI models and get one of the “Vision” models.",
        )?;
    let path = |pack: &str, role: &str| linked.packs.get(pack).and_then(|m| m.get(role)).map(|f| f.path.clone());
    let gpu = cs_ai::fit(cat.packs.iter().find(|p| p.id == vision).ok_or("unknown model")?, &hw) == cs_ai::Fit::Gpu;
    let engines = if gpu { ["llama-cpp-vulkan", "llama-cpp-cpu"] } else { ["llama-cpp-cpu", "llama-cpp-vulkan"] };
    let (engine, server) = engines
        .iter()
        .find_map(|e| ready(e).then(|| path(e, "archive")).flatten().map(|p| (*e, p)))
        .ok_or("The AI engine (llama.cpp) is not set up yet. Open Settings → AI models and get the “Engine”.")?;
    let files = cs_vision::EngineFilesOwned {
        server,
        model: path(&vision, "model").ok_or("model file missing")?,
        projector: path(&vision, "projector").ok_or("projector file missing")?,
        work_dir: data.join("logs"),
    };
    Ok((files, gpu && engine == "llama-cpp-vulkan", vision))
}

impl Vision {
    /// Stop the engine and free the graphics memory (waits for the photo being looked at).
    pub fn stop(&self) {
        self.cancel.store(true, Ordering::Relaxed);
        if let Ok(mut e) = self.engine.lock() {
            *e = None; // Drop ends the server
        }
    }

    /// Stop without waiting (closing ChronoSort): the engine is dropped now if it is idle; if it is busy with a
    /// photo, the job object it runs in ends it when ChronoSort's process ends (cs_platform::end_with_us).
    pub fn stop_now(&self) {
        self.cancel.store(true, Ordering::Relaxed);
        if let Ok(mut e) = self.engine.try_lock() {
            *e = None;
        }
    }

    /// The engine is loaded (or busy, which also means loaded).
    pub fn loaded(&self) -> bool {
        self.engine.try_lock().map(|e| e.is_some()).unwrap_or(true)
    }

    /// Estimate the year of these photos (rel path, absolute path, format name). Results come one by one.
    pub fn date_photos(
        &self,
        data: &Path,
        jobs: Vec<(String, PathBuf, String)>,
        status: &dyn Fn(Status),
        result: &dyn Fn(DateResult),
    ) -> Res<usize> {
        self.cancel.store(false, Ordering::Relaxed);
        let mut guard = self.engine.lock().map_err(err)?;
        if guard.is_none() {
            let (files, gpu, pack) = pick(data)?;
            status(Status::Starting);
            let eng =
                cs_vision::Engine::start(&files.as_ref(), gpu, std::time::Duration::from_secs(300)).map_err(err)?;
            *guard = Some((pack, eng));
        }
        let (_, eng) = guard.as_ref().ok_or("engine missing")?;
        let births = birth_check(data);
        status(Status::Running);
        let total = jobs.len();
        let mut done = 0;
        for (rel, abs, format) in jobs {
            if self.cancel.load(Ordering::Relaxed) {
                break;
            }
            let mut people = vec![];
            let r = (|| -> Res<cs_vision::DateGuess> {
                let fmt = cs_scan::Format::from_name(&format);
                let full = cs_thumb::load(&abs, fmt, cs_faces::folder::LOAD_SIDE).map_err(err)?.to_rgb8();
                if let Some(b) = &births {
                    people = b.present(&full);
                }
                let img = if full.width().max(full.height()) > MODEL_SIDE {
                    image::DynamicImage::ImageRgb8(full).thumbnail(MODEL_SIDE, MODEL_SIDE).to_rgb8()
                } else {
                    full
                };
                let mut jpeg = Vec::new();
                image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 88).encode_image(&img).map_err(err)?;
                let mut g = eng.date_photo(&jpeg).map_err(err)?;
                // Hard rule: not before the youngest recognised person was born.
                if let Some(min) = people.iter().map(|p| i32::from(p.born)).max()
                    && g.best_year < min
                {
                    g.best_year = min;
                    g.earliest_year = g.earliest_year.max(min);
                    g.latest_year = g.latest_year.max(min);
                }
                Ok(g)
            })();
            done += 1;
            result(DateResult { rel, guess: r, people, done, total });
        }
        Ok(done)
    }
}
