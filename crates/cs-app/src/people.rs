//! People: find faces in a folder, group the ones that look alike, and remember the people the user names, so
//! they are recognised again next time. Everything runs on this PC. The people library (`<data>/people.db`)
//! holds names, face fingerprints, years and small face crops — never photo paths. Photos are only read.
//! Moved from the Tauri app's `people.rs` (2026-11-28).

use crate::{Res, err};
use cs_faces::folder::{FaceScan, LOAD_SIDE};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Face crops shown in the app (and stored with a named person).
pub const CROP_SIDE: u32 = 128;
/// A suggestion this alike is a confident one; weaker ones (seen: wrong people in group photos at 40 %) are
/// only offered as "might be", without filling the name in.
pub const SURE: f32 = 0.5;

pub use cs_db::PersonRow;

pub fn people_db(data: &Path) -> Res<cs_db::Db> {
    std::fs::create_dir_all(data).map_err(err)?;
    cs_db::Db::open(&data.join("people.db")).map_err(err)
}

pub const NOT_SET_UP: &str =
    "Face recognition is not set up yet. Open Settings → AI models and get “Faces” (a small download, about 40 MB).";

/// The face models of the "faces-opencv" pack (linked, or downloaded into `<data>/models/faces-opencv`).
pub fn load_models(data: &Path) -> Res<cs_faces::FaceModels> {
    let linked = cs_ai::Linked::load(&crate::ai::models_json(data)).map_err(err)?;
    let role = |r: &str, name: &str| {
        linked
            .packs
            .get("faces-opencv")
            .and_then(|m| m.get(r))
            .map(|f| f.path.clone())
            .or_else(|| Some(crate::ai::models_dir(data).join("faces-opencv").join(name)))
            .filter(|p| p.is_file())
    };
    let (Some(det), Some(rec)) = (
        role("detector", "face_detection_yunet_2023mar.onnx"),
        role("recogniser", "face_recognition_sface_2021dec.onnx"),
    ) else {
        return Err(NOT_SET_UP.into());
    };
    cs_faces::FaceModels::load(&det, &rec).map_err(err)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Suggestion {
    pub person_id: i64,
    pub name: String,
    /// 0..1, how alike (cosine similarity).
    pub similarity: f32,
}

impl Suggestion {
    pub fn sure(&self) -> bool {
        self.similarity >= SURE
    }
}

/// The last face search.
pub struct FaceSession {
    pub root: PathBuf,
    pub scan: FaceScan,
    /// Photo path (relative) -> year, when the photo's date is known.
    pub years: HashMap<String, i16>,
    /// The first suggestion of each found group (same order as `scan.groups`).
    pub suggestions: Vec<Option<Suggestion>>,
    crops: Mutex<HashMap<usize, image::RgbImage>>,
}

/// Best known person for some faces (their average fingerprint).
fn suggest_from(known: &[cs_db::KnownPerson], embs: &[&[f32]]) -> Option<Suggestion> {
    if known.is_empty() || embs.is_empty() {
        return None;
    }
    let c = cs_faces::centroid(embs);
    let samples: Vec<Vec<Vec<f32>>> = known.iter().map(|k| k.2.clone()).collect();
    cs_faces::identify(&c, &samples).map(|(i, s)| Suggestion {
        person_id: known[i].0,
        name: known[i].1.clone(),
        similarity: s,
    })
}

/// Find and group the faces in a folder (read-only). `years`: photo years, when the folder was just analysed.
pub fn find_faces(
    data: &Path,
    root: &Path,
    years: HashMap<String, i16>,
    progress: &(dyn Fn(usize, usize) + Sync),
) -> Res<FaceSession> {
    if !root.is_dir() {
        return Err("That folder cannot be found.".into());
    }
    let models = load_models(data)?;
    let scan = cs_faces::folder::scan_folder(root, &models, progress).map_err(err)?;
    let known = people_db(data)?.all_samples().map_err(err)?;
    let suggestions = scan
        .groups
        .iter()
        .map(|g| suggest_from(&known, &g.iter().map(|&i| scan.faces[i].embedding.as_slice()).collect::<Vec<_>>()))
        .collect();
    Ok(FaceSession { root: root.to_path_buf(), scan, years, suggestions, crops: Mutex::new(HashMap::new()) })
}

impl FaceSession {
    /// Which known person these faces look like (after the user merged or split groups).
    pub fn suggest(&self, data: &Path, faces: &[usize]) -> Option<Suggestion> {
        let embs: Vec<&[f32]> =
            faces.iter().filter_map(|&i| self.scan.faces.get(i)).map(|f| f.embedding.as_slice()).collect();
        suggest_from(&people_db(data).ok()?.all_samples().ok()?, &embs)
    }

    /// The crop of one found face (made on first use, then kept for the session).
    pub fn crop(&self, i: usize) -> Res<image::RgbImage> {
        if let Some(c) = self.crops.lock().map_err(err)?.get(&i) {
            return Ok(c.clone());
        }
        let f = self.scan.faces.get(i).ok_or("unknown face")?;
        let abs = self.photo(i)?;
        let img = cs_thumb::load(&abs, cs_scan::Format::from_name(&f.format), LOAD_SIDE).map_err(err)?.to_rgb8();
        let crop = cs_faces::face_crop(&img, &f.face, CROP_SIDE);
        self.crops.lock().map_err(err)?.insert(i, crop.clone());
        Ok(crop)
    }

    /// The photo a face was found in.
    pub fn photo(&self, i: usize) -> Res<PathBuf> {
        let f = self.scan.faces.get(i).ok_or("unknown face")?;
        cs_exec::join_rel(&self.root, &f.rel).map_err(err)
    }

    pub fn year_of(&self, i: usize) -> Option<i16> {
        self.years.get(&self.scan.faces.get(i)?.rel).copied()
    }

    /// Remember these faces as a person: someone known (`person_id`) or a name (new, or matching a known one).
    pub fn save_person(&self, data: &Path, name: Option<&str>, person_id: Option<i64>, faces: &[usize]) -> Res<i64> {
        if faces.is_empty() {
            return Err("No faces chosen.".into());
        }
        let db = people_db(data)?;
        let id = match (person_id, name) {
            (Some(id), _) => {
                db.person_name(id).map_err(err)?.ok_or("That person was forgotten in the meantime.")?;
                id
            }
            (None, Some(n)) => {
                let n = cs_db::clean_name(n)?;
                match db.person_by_name(&n).map_err(err)? {
                    Some(id) => id,
                    None => db.add_person(&n).map_err(err)?,
                }
            }
            (None, None) => return Err("Please type a name.".into()),
        };
        let samples: Vec<cs_db::Sample> = faces
            .iter()
            .filter_map(|&i| self.scan.faces.get(i).map(|f| (i, f)))
            .map(|(i, f)| cs_db::Sample {
                embedding: f.embedding.clone(),
                year: self.years.get(&f.rel).copied(),
                crop: self.crop(i).ok().and_then(|c| jpeg(&c).ok()),
            })
            .collect();
        db.add_samples(id, &samples).map_err(err)?;
        Ok(id)
    }
}

fn jpeg(img: &image::RgbImage) -> Res<Vec<u8>> {
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85).encode_image(img).map_err(err)?;
    Ok(out)
}

pub fn list(data: &Path) -> Res<Vec<PersonRow>> {
    people_db(data)?.people().map_err(err)
}

/// The stored face crop of a named person (JPEG).
pub fn cover(data: &Path, id: i64) -> Option<Vec<u8>> {
    people_db(data).ok()?.person_cover(id).ok()?
}

/// Set (or clear with None) a person's birth year.
pub fn set_birth_year(data: &Path, id: i64, year: Option<i16>) -> Res<()> {
    let this_year = cs_model::civil::from_unix(crate::now_unix()).0 as i16;
    if let Some(y) = year
        && !(1850..=this_year).contains(&y)
    {
        return Err(format!("Please type a birth year between 1850 and {this_year}."));
    }
    people_db(data)?.set_birth_year(id, year).map_err(err).map(|_| ())
}

pub fn rename(data: &Path, id: i64, name: &str) -> Res<()> {
    let n = cs_db::clean_name(name)?;
    people_db(data)?.rename_person(id, &n).map_err(err).map(|_| ())
}

/// Forget a person: their name and every stored face are deleted. Photos are not touched.
pub fn forget(data: &Path, id: i64) -> Res<()> {
    people_db(data)?.delete_person(id).map_err(err).map(|_| ())
}

/// `other`'s faces move to `keep`.
pub fn merge(data: &Path, keep: i64, other: i64) -> Res<()> {
    people_db(data)?.merge_people(keep, other).map_err(err).map(|_| ())
}

/// Forget everyone: the people file itself is deleted (also its journal files), so no names or face
/// fingerprints remain on disk. Photos are not touched.
pub fn forget_everyone(data: &Path) -> Res<()> {
    for name in ["people.db", "people.db-wal", "people.db-shm"] {
        match std::fs::remove_file(data.join(name)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn people_library_without_models() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(load_models(d.path()).err().as_deref(), Some(NOT_SET_UP));
        let db = people_db(d.path()).unwrap();
        let a = db.add_person("Anna").unwrap();
        let b = db.add_person("Ben").unwrap();
        drop(db);
        set_birth_year(d.path(), a, Some(1950)).unwrap();
        assert!(set_birth_year(d.path(), a, Some(1700)).is_err());
        rename(d.path(), b, "  Benjamin   B ").unwrap();
        let l = list(d.path()).unwrap();
        assert_eq!(l.iter().find(|p| p.id == a).and_then(|p| p.birth_year), Some(1950));
        assert!(l.iter().any(|p| p.name == "Benjamin B"));
        merge(d.path(), a, b).unwrap();
        assert_eq!(list(d.path()).unwrap().len(), 1);
        forget(d.path(), a).unwrap();
        assert!(list(d.path()).unwrap().is_empty());
        forget_everyone(d.path()).unwrap();
        assert!(!d.path().join("people.db").exists());
    }
}
