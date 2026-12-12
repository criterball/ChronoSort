//! "Add a place": GPS + place names for many photos at once, offline. The work is done by cs-geo (ExifTool,
//! verified backups in `<folder>\.chronosort\place-backups`, undo). Moved from the Tauri app's `places.rs`
//! (2026-11-28).

use crate::{Res, err};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::AtomicBool;

pub use cs_geo::{Country, Manifest, Place, Region, Report, Target, UndoReport};

/// The place list, loaded once from ExifTool's built-in database (~3 s).
static PLACES: OnceLock<cs_geo::Places> = OnceLock::new();

pub fn places() -> Res<&'static cs_geo::Places> {
    if let Some(p) = PLACES.get() {
        return Ok(p);
    }
    let mut cmd = std::process::Command::new(crate::exiftool::path()?);
    cmd.args(["-api", "geolocation", "-listgeo"]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // no console window
    }
    let out = cmd.output().map_err(err)?;
    let list = cs_geo::parse_listgeo(&String::from_utf8_lossy(&out.stdout));
    if list.is_empty() {
        return Err("The place list could not be read from ExifTool.".into());
    }
    Ok(PLACES.get_or_init(|| cs_geo::Places::new(list)))
}

#[derive(Clone, Debug)]
pub struct FoundFile {
    pub rel: String,
    pub abs: PathBuf,
    pub kind: cs_model::MediaKind,
    pub has_place: bool,
}

#[derive(Clone, Debug)]
pub struct Folder {
    pub folder: PathBuf,
    pub files: Vec<FoundFile>,
    /// Earlier runs in this folder (for Undo).
    pub runs: Vec<Manifest>,
}

/// Look at a folder: its photos and videos, and which already have a location (one ExifTool pass).
pub fn scan(root: &Path) -> Res<Folder> {
    if !root.is_dir() {
        return Err("That folder cannot be found.".into());
    }
    let scan = cs_scan::scan(root).map_err(err)?;
    let media: Vec<_> = scan
        .files
        .into_iter()
        .filter(|f| matches!(f.kind, cs_model::MediaKind::Image | cs_model::MediaKind::Video))
        .collect();
    let lines = crate::exiftool::run(&[
        "-charset".into(),
        "filename=utf8".into(),
        "-j".into(),
        "-n".into(),
        "-r".into(),
        "-i".into(),
        ".chronosort".into(),
        "-GPSLatitude".into(),
        "-GPSCoordinates".into(),
        "-XMP-photoshop:Country".into(),
        root.display().to_string(),
    ])?;
    // The JSON array follows the summary lines ("3 directories scanned"): from the first line starting with "["
    // to the last "]".
    let json: String = match lines.iter().position(|l| l.starts_with('[')) {
        Some(a) => {
            let text = lines[a..].join("\n");
            text.rfind(']').map_or_else(|| "[]".to_string(), |e| text[..=e].to_string())
        }
        None => "[]".into(),
    };
    let tagged: HashSet<String> = serde_json::from_str::<Vec<serde_json::Value>>(&json)
        .unwrap_or_default()
        .into_iter()
        .filter(|v| v.get("GPSLatitude").is_some() || v.get("GPSCoordinates").is_some() || v.get("Country").is_some())
        .filter_map(|v| v["SourceFile"].as_str().map(same_path))
        .collect();
    let files = media
        .into_iter()
        .map(|f| {
            let has_place = tagged.contains(&same_path(&f.abs.to_string_lossy()));
            FoundFile { rel: f.rel, abs: f.abs, kind: f.kind, has_place }
        })
        .collect();
    Ok(Folder { folder: root.to_path_buf(), files, runs: cs_geo::runs(root) })
}

/// A path in one comparable form: forward slashes, no doubled slashes (a folder typed as `D:\Photos\` gives
/// ExifTool paths like `D:/Photos//2009/a.jpg`), lower case.
fn same_path(p: &str) -> String {
    let mut out = String::with_capacity(p.len());
    for c in p.chars().map(|c| if c == '\\' { '/' } else { c }) {
        if !(c == '/' && out.ends_with('/')) {
            out.push(c);
        }
    }
    out.to_lowercase()
}

#[derive(Clone, Debug, Default)]
pub struct Found {
    pub places: Vec<Place>,
    pub regions: Vec<Region>,
    pub countries: Vec<Country>,
}

impl Found {
    /// Areas first when the best area is much bigger than the biggest matching town: "tuscany" → the Italian
    /// region, not the small Canadian town; "new york" → still the city.
    pub fn regions_first(&self) -> bool {
        let Some(r) = self.regions.first() else { return false };
        let town = self.places.iter().map(|p| p.population).max().unwrap_or(0);
        town < 1_000_000 && r.population > 2 * town
    }
}

pub fn search(query: &str) -> Res<Found> {
    let p = places()?;
    Ok(Found {
        places: p.search(query, 12).into_iter().cloned().collect(),
        regions: p.regions(query, 5),
        countries: p.countries(query, 6),
    })
}

/// Add the place to these files (relative paths in `folder`). A verified copy of each is kept first.
pub fn apply(
    folder: &Path,
    rels: &[String],
    target: &Target,
    progress: &(dyn Fn(usize, usize) + Sync),
    cancel: &AtomicBool,
) -> Res<Report> {
    let jobs: Vec<cs_geo::Job> = rels
        .iter()
        .filter(|r| !r.split('/').any(|c| c == ".." || c.is_empty()) && !Path::new(r).is_absolute())
        .map(|rel| {
            let video = matches!(
                rel.rsplit('.').next().map(str::to_ascii_lowercase).as_deref(),
                Some("mov" | "mp4" | "m4v" | "3gp")
            );
            cs_geo::Job { rel: rel.clone(), video }
        })
        .collect();
    let run = {
        let (y, mo, d, h, mi, s) = cs_model::civil::from_unix(crate::now_unix());
        format!("{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}")
    };
    cs_geo::apply(&crate::exiftool::path()?, folder, &jobs, target, &run, progress, cancel).map_err(err)
}

/// Put the files of a run back the way they were.
pub fn undo(folder: &Path, run: &str) -> Res<UndoReport> {
    if run.contains(['/', '\\', '.']) {
        return Err("unknown run".into());
    }
    cs_geo::undo(folder, run).map_err(err)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_path_ignores_slash_style() {
        assert_eq!(same_path(r"D:\Photos\/2009/A.jpg"), same_path("d:/photos/2009/a.JPG"));
        assert_ne!(same_path("d:/photos/a.jpg"), same_path("d:/photos/b.jpg"));
    }

    #[test]
    fn search_add_and_undo() {
        let _g = crate::fileops::TEST_LOCK.lock();
        let d = tempfile::tempdir().unwrap();
        // A tiny real JPEG.
        let img = image::RgbImage::from_pixel(8, 8, image::Rgb([200, 100, 50]));
        img.save(d.path().join("a.jpg")).unwrap();
        let f = scan(d.path()).unwrap();
        assert_eq!(f.files.len(), 1);
        assert!(!f.files[0].has_place);
        let found = search("adelaide").unwrap();
        let p = found.places.first().expect("Adelaide is in the list").clone();
        let rep = apply(d.path(), &["a.jpg".into()], &Target::City { place: p }, &|_, _| {}, &AtomicBool::new(false))
            .unwrap();
        assert_eq!(rep.changed, 1);
        assert!(scan(d.path()).unwrap().files[0].has_place);
        let u = undo(d.path(), &rep.run).unwrap();
        assert_eq!(u.restored, 1);
        assert!(!scan(d.path()).unwrap().files[0].has_place);
        assert!(!search("tuscany").unwrap().regions.is_empty());
    }
}
