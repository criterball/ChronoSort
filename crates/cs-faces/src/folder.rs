//! Faces in a whole folder: scan (read-only), detect, fingerprint, group.

use crate::group::{ASK, ASK_YOUNG, Answers, Clue, Grouping, JOIN, JOIN_YOUNG, group_with};
use crate::{Face, FaceModels, MIN_SCORE};
use cs_model::MediaKind;
use rayon::prelude::*;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Longest side photos are decoded at: plenty for YuNet (which works at 640)
/// and keeps small faces sharp enough for the 112×112 fingerprint crop.
pub const LOAD_SIDE: u32 = 1600;
/// Faces smaller than this (pixels, shortest bbox side at LOAD_SIDE) give
/// unreliable fingerprints and are skipped.
pub const MIN_FACE_PX: f32 = 40.0;

#[derive(Debug, Clone, Serialize)]
pub struct FoundFace {
    /// Path relative to the scanned folder, `/`-separated.
    pub rel: String,
    /// Content-sniffed format name (cs_scan::Format::name), for reloading.
    pub format: String,
    pub face: Face,
    /// Width and height of the picture `face` is measured in (upright, at most LOAD_SIDE).
    pub size: (u32, u32),
    /// Faces in the same photo (1 = a portrait).
    pub faces_in_photo: usize,
    #[serde(skip)]
    pub embedding: Vec<f32>,
}

#[derive(Debug, Default, Serialize)]
pub struct FaceScan {
    pub root: PathBuf,
    pub photos: usize,
    pub photos_with_faces: usize,
    pub faces: Vec<FoundFace>,
    /// Groups of indices into `faces`, largest first.
    pub groups: Vec<Vec<usize>>,
    /// Pairs of groups (indices into `groups`) that may be the same person: worth asking the user.
    pub maybe: Vec<(usize, usize, f32)>,
    pub errors: Vec<(String, String)>,
}

impl FaceScan {
    /// Group the faces. `who`: for each face the named person it clearly is, if any. `young`: stricter, for photos of
    /// young children.
    pub fn regroup(&mut self, who: &[Option<i64>], young: bool) {
        let all: Vec<usize> = (0..self.faces.len()).collect();
        let g = self.group_some(&all, who, &Answers::default(), young);
        (self.groups, self.maybe) = (g.groups, g.maybe);
    }

    /// Group only these faces (`who` and `said` speak of all faces of the scan).
    pub fn group_some(&self, some: &[usize], who: &[Option<i64>], said: &Answers, young: bool) -> Grouping {
        let mut photos = std::collections::HashMap::<&str, usize>::new();
        let clues: Vec<Clue> = some
            .iter()
            .map(|&i| {
                let n = photos.len();
                Clue { photo: *photos.entry(&self.faces[i].rel).or_insert(n), who: who.get(i).copied().flatten() }
            })
            .collect();
        let embs: Vec<Vec<f32>> = some.iter().map(|&i| self.faces[i].embedding.clone()).collect();
        let place: std::collections::HashMap<usize, usize> = some.iter().enumerate().map(|(k, &i)| (i, k)).collect();
        let here = |v: &[(usize, usize)]| -> Vec<(usize, usize)> {
            v.iter().filter_map(|(a, b)| Some((*place.get(a)?, *place.get(b)?))).collect()
        };
        let said = Answers { apart: here(&said.apart), together: here(&said.together) };
        let (join, ask) = if young { (JOIN_YOUNG, ASK_YOUNG) } else { (JOIN, ASK) };
        let mut g = group_with(&embs, &clues, &said, join, ask);
        g.groups.iter_mut().flatten().for_each(|k| *k = some[*k]);
        g
    }
}

/// Faces of one photo with their fingerprints, or why it could not be read.
type PhotoFaces = Result<((u32, u32), Vec<(Face, Vec<f32>)>), String>;

/// `progress(done, total)` is called as photos are processed.
pub fn scan_folder(
    root: &Path,
    models: &FaceModels,
    progress: &(dyn Fn(usize, usize) + Sync),
) -> std::io::Result<FaceScan> {
    let scan = cs_scan::scan(root)?;
    let photos: Vec<_> = scan.files.iter().filter(|f| f.kind == MediaKind::Image).collect();
    let total = photos.len();
    let done = AtomicUsize::new(0);
    let results: Vec<(String, &'static str, PhotoFaces)> = photos
        .par_iter()
        .map(|f| {
            let abs = root.join(f.rel.replace('/', std::path::MAIN_SEPARATOR_STR));
            let r = (|| {
                let img = cs_thumb::load(&abs, f.format, LOAD_SIDE).map_err(|e| e.to_string())?.to_rgb8();
                let faces = models.detect(&img, MIN_SCORE).map_err(|e| e.to_string())?;
                faces
                    .into_iter()
                    .filter(|x| x.bbox[2].min(x.bbox[3]) >= MIN_FACE_PX)
                    .map(|x| models.embed(&img, &x).map(|e| (x, e)).map_err(|e| e.to_string()))
                    .collect::<Result<Vec<_>, _>>()
                    .map(|v| (img.dimensions(), v))
            })();
            progress(done.fetch_add(1, Ordering::Relaxed) + 1, total);
            (f.rel.clone(), f.format.name(), r)
        })
        .collect();

    let mut out = FaceScan { root: root.to_path_buf(), photos: total, ..Default::default() };
    out.errors = scan.errors.iter().map(|(p, e)| (p.display().to_string(), e.clone())).collect();
    for (rel, format, r) in results {
        match r {
            Ok((size, faces)) => {
                out.photos_with_faces += usize::from(!faces.is_empty());
                let n = faces.len();
                for (face, embedding) in faces {
                    out.faces.push(FoundFace {
                        rel: rel.clone(),
                        format: format.to_string(),
                        face,
                        size,
                        faces_in_photo: n,
                        embedding,
                    });
                }
            }
            Err(e) => out.errors.push((rel, e)),
        }
    }
    // Stable order (paths sorted) so grouping is repeatable.
    out.faces.sort_by(|a, b| a.rel.cmp(&b.rel).then(a.face.bbox[0].total_cmp(&b.face.bbox[0])));
    out.regroup(&[], false);
    Ok(out)
}
