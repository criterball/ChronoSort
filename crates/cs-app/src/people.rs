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
/// Below this, no name is mentioned at all (two different children are often 0.4 alike).
const MIGHT: f32 = 0.42;
/// A face this alike to a named person, and to nobody else, is taken as theirs when grouping.
const CLEAR: f32 = 0.6;
/// How far the best person must be ahead of the next one: brothers and sisters are often close together.
const LEAD: f32 = 0.06;
/// Instead of SURE when the photos show young children.
const SURE_YOUNG: f32 = 0.6;

pub use cs_db::PersonRow;
pub use cs_faces::group::Answers;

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
    /// Someone else these faces look almost as much like.
    pub rival: Option<String>,
    /// Photos of young children: be sure later.
    pub young: bool,
}

impl Suggestion {
    pub fn sure(&self) -> bool {
        self.similarity >= if self.young { SURE_YOUNG } else { SURE } && self.rival.is_none()
    }
}

/// The last face search.
pub struct FaceSession {
    pub root: PathBuf,
    pub scan: FaceScan,
    /// Photo path (relative) -> year, when the photo's date is known.
    pub years: HashMap<String, i16>,
    /// The user said there are young children in these photos: group and suggest more carefully.
    pub young: bool,
    /// Faces the user named in an earlier search: (person, name, faces). They are not in `sorted`.
    pub named: Vec<(i64, String, Vec<usize>)>,
    /// The first grouping of all other faces.
    pub sorted: Sorted,
    crops: Mutex<HashMap<usize, image::RgbImage>>,
}

/// Groups of faces that have no name yet.
#[derive(Clone, Debug, Default)]
pub struct Sorted {
    pub groups: Vec<Vec<usize>>,
    /// Pairs of groups that may be the same person.
    pub maybe: Vec<(usize, usize, f32)>,
    /// Who each group looks like.
    pub suggestions: Vec<Option<Suggestion>>,
}

/// Which faces have a name already: face -> person.
pub type Named = HashMap<usize, i64>;

/// This alike is the very same picture of a face (up to rounding).
const SAME_PICTURE: f32 = 0.9999;

/// How alike a face is to its best match among a person's remembered faces.
fn likeness(face: &[f32], samples: &[Vec<f32>]) -> f32 {
    samples.iter().map(|s| cs_faces::similarity(face, s)).fold(-1.0, f32::max)
}

/// The named person this face clearly is (index into `known`): at least `least` alike, and well ahead of everyone else.
pub(crate) fn clearly(face: &[f32], known: &[cs_db::KnownPerson], least: f32) -> Option<usize> {
    let mut all: Vec<(usize, f32)> = known.iter().enumerate().map(|(i, k)| (i, likeness(face, &k.2))).collect();
    all.sort_by(|a, b| b.1.total_cmp(&a.1));
    let next = all.get(1).map_or(-1.0, |x| x.1);
    all.first().filter(|b| b.1 >= least && b.1 - next >= LEAD).map(|b| b.0)
}

/// Best known person for some faces: the mean likeness over all of them, so one odd face does not decide.
fn suggest_from(known: &[cs_db::KnownPerson], embs: &[&[f32]]) -> Option<Suggestion> {
    if embs.is_empty() {
        return None;
    }
    let mut all: Vec<(&cs_db::KnownPerson, f32)> =
        known.iter().map(|k| (k, embs.iter().map(|e| likeness(e, &k.2)).sum::<f32>() / embs.len() as f32)).collect();
    all.sort_by(|a, b| b.1.total_cmp(&a.1));
    let &(k, similarity) = all.first().filter(|b| b.1 >= MIGHT)?;
    let rival = all.get(1).filter(|n| similarity - n.1 < LEAD).map(|n| n.0.1.clone());
    Some(Suggestion { person_id: k.0, name: k.1.clone(), similarity, rival, young: false })
}

/// The people who can be in photos of these years: nobody who was born later.
fn alive(known: &[cs_db::KnownPerson], born: &HashMap<i64, i16>, year: Option<i16>) -> Vec<cs_db::KnownPerson> {
    known.iter().filter(|k| year.zip(born.get(&k.0)).is_none_or(|(y, b)| y >= *b)).cloned().collect()
}

type Library = (Vec<cs_db::KnownPerson>, HashMap<i64, i16>);

/// Everyone named, with their birth years.
fn library(data: &Path) -> Res<Library> {
    let db = people_db(data)?;
    let born = db.people().map_err(err)?.into_iter().filter_map(|p| Some((p.id, p.birth_year?))).collect();
    Ok((db.all_samples().map_err(err)?, born))
}

/// Find and group the faces in a folder (read-only). `years`: photo years, when the folder was just analysed.
pub fn find_faces(
    data: &Path,
    root: &Path,
    years: HashMap<String, i16>,
    young: bool,
    progress: &(dyn Fn(usize, usize) + Sync),
) -> Res<FaceSession> {
    if !root.is_dir() {
        return Err("That folder cannot be found.".into());
    }
    let models = load_models(data)?;
    let scan = cs_faces::folder::scan_folder(root, &models, progress).map_err(err)?;
    let mut s = FaceSession {
        root: root.to_path_buf(),
        scan,
        years,
        young,
        named: vec![],
        sorted: Sorted::default(),
        crops: Mutex::new(HashMap::new()),
    };
    // Faces named in an earlier search are left out.
    let known = library(data)?.0;
    for k in &known {
        let same = |i: &usize| likeness(&s.scan.faces[*i].embedding, &k.2) >= SAME_PICTURE;
        let faces: Vec<usize> = (0..s.scan.faces.len()).filter(same).collect();
        if !faces.is_empty() {
            s.named.push((k.0, k.1.clone(), faces));
        }
    }
    let named: Named = s.named.iter().flat_map(|n| n.2.iter().map(|&f| (f, n.0))).collect();
    s.sorted = s.sort_rest(data, &named, &Answers::default())?;
    Ok(s)
}

impl FaceSession {
    /// Group the faces that have no name yet. The more is named, the better this gets: people the user told apart stay
    /// apart, and whoever is named in a photo is not one of the other faces in it.
    pub fn sort_rest(&self, data: &Path, named: &Named, said: &Answers) -> Res<Sorted> {
        let lib = library(data)?;
        let in_photo = self.in_photo(named);
        let rest: Vec<usize> = (0..self.scan.faces.len()).filter(|i| !named.contains_key(i)).collect();
        let mut who = vec![None; self.scan.faces.len()];
        for &i in &rest {
            let can = self.candidates(&lib, &[i], &in_photo);
            who[i] = clearly(&self.scan.faces[i].embedding, &can, CLEAR).map(|k| can[k].0);
        }
        let g = self.scan.group_some(&rest, &who, said, self.young);
        let suggestions = g.groups.iter().map(|f| self.suggest_in(&lib, f, &in_photo)).collect();
        Ok(Sorted { groups: g.groups, maybe: g.maybe, suggestions })
    }

    /// Which known person these faces look like (after the user changed a group).
    pub fn suggest(&self, data: &Path, faces: &[usize], named: &Named) -> Option<Suggestion> {
        self.suggest_in(&library(data).ok()?, faces, &self.in_photo(named))
    }

    fn suggest_in(&self, lib: &Library, faces: &[usize], in_photo: &HashMap<&str, Vec<i64>>) -> Option<Suggestion> {
        let embs: Vec<&[f32]> =
            faces.iter().filter_map(|&i| self.scan.faces.get(i)).map(|f| f.embedding.as_slice()).collect();
        suggest_from(&self.candidates(lib, faces, in_photo), &embs).map(|s| Suggestion { young: self.young, ..s })
    }

    /// Who is named in each photo.
    fn in_photo(&self, named: &Named) -> HashMap<&str, Vec<i64>> {
        let mut m: HashMap<&str, Vec<i64>> = HashMap::new();
        for (&f, &p) in named {
            if let Some(x) = self.scan.faces.get(f) {
                m.entry(&x.rel).or_default().push(p);
            }
        }
        m
    }

    /// The people these faces can be: born by then, and not already named as another face in one of the photos.
    fn candidates(
        &self,
        lib: &Library,
        faces: &[usize],
        in_photo: &HashMap<&str, Vec<i64>>,
    ) -> Vec<cs_db::KnownPerson> {
        let taken: std::collections::HashSet<i64> = faces
            .iter()
            .filter_map(|&i| in_photo.get(self.scan.faces.get(i)?.rel.as_str()))
            .flatten()
            .copied()
            .collect();
        let first = faces.iter().filter_map(|&i| self.year_of(i)).min();
        let mut can = alive(&lib.0, &lib.1, first);
        can.retain(|k| !taken.contains(&k.0));
        can
    }

    /// These faces are not who they were named as: forget them.
    pub fn unname(&self, data: &Path, faces: &[usize]) -> Res<()> {
        let e: Vec<&[f32]> =
            faces.iter().filter_map(|&i| self.scan.faces.get(i)).map(|f| f.embedding.as_slice()).collect();
        people_db(data)?.remove_faces(&e).map_err(err)
    }

    /// Two groups with faces in the same photo cannot be one person.
    pub fn share_a_photo(&self, a: &[usize], b: &[usize]) -> bool {
        let of = |i: &usize| self.scan.faces.get(*i).map(|f| f.rel.as_str());
        let photos: std::collections::HashSet<_> = a.iter().filter_map(of).collect();
        b.iter().filter_map(of).any(|p| photos.contains(p))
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
    fn brothers_are_a_question_not_an_answer() {
        let at = |deg: f32| vec![deg.to_radians().cos(), deg.to_radians().sin()];
        let known = vec![(1, "Ben".to_string(), vec![at(0.0)]), (2, "Tom".to_string(), vec![at(30.0)])];
        // Halfway between the two: a likely name, but not sure, and not used for grouping.
        let s = suggest_from(&known, &[&at(14.0)]).unwrap();
        assert!(!s.sure() && s.name == "Ben" && s.rival.as_deref() == Some("Tom"));
        assert_eq!(clearly(&at(14.0), &known, CLEAR), None);
        assert!(suggest_from(&known, &[&at(1.0), &at(3.0)]).unwrap().sure());
        assert_eq!(clearly(&at(29.0), &known, CLEAR), Some(1));
        assert_eq!(suggest_from(&known, &[&at(120.0)]), None);
        // 0.57 alike: enough for a grown-up, not for a young child.
        let s = suggest_from(&known[..1], &[&at(55.0)]).unwrap();
        assert!(s.sure() && !Suggestion { young: true, ..s }.sure());
        // Tom was born after the photo was taken: it can only be Ben.
        let then = alive(&known, &HashMap::from([(2, 1990)]), Some(1985));
        assert!(suggest_from(&then, &[&at(14.0)]).unwrap().sure());
        assert_eq!(alive(&known, &HashMap::from([(2, 1990)]), None).len(), 2, "an undated photo rules nobody out");
    }

    /// The user names one of two alike children, then sorts the rest again.
    #[test]
    fn sorting_the_rest_again() {
        let at = |deg: f32| vec![deg.to_radians().cos(), deg.to_radians().sin()];
        let face = |rel: &str, deg: f32| cs_faces::folder::FoundFace {
            rel: rel.into(),
            format: "jpeg".into(),
            face: cs_faces::Face { bbox: [0.0; 4], landmarks: [[0.0; 2]; 5], score: 1.0 },
            size: (100, 100),
            faces_in_photo: 1,
            embedding: at(deg),
        };
        let d = tempfile::tempdir().unwrap();
        let faces = vec![face("a", 0.0), face("b", 2.0), face("both", 1.0), face("both", 12.0), face("c", 13.0)];
        let s = FaceSession {
            root: d.path().into(),
            scan: FaceScan { faces, ..Default::default() },
            years: HashMap::new(),
            young: false,
            named: vec![],
            sorted: Sorted::default(),
            crops: Mutex::new(HashMap::new()),
        };
        let ben = s.save_person(d.path(), Some("Ben"), None, &[0, 1, 2]).unwrap();
        let named: Named = [(0, ben), (1, ben), (2, ben)].into();
        let r = s.sort_rest(d.path(), &named, &Answers::default()).unwrap();
        assert_eq!(r.groups, [vec![3, 4]], "only the faces without a name");
        assert_eq!(r.suggestions, [None], "Ben is in that photo already, so this is somebody else");
        let said = Answers { apart: vec![(3, 4)], ..Default::default() };
        assert_eq!(s.sort_rest(d.path(), &named, &said).unwrap().groups.len(), 2);
        s.unname(d.path(), &[0, 1, 2]).unwrap();
        assert_eq!(list(d.path()).unwrap()[0].samples, 0);
    }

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
