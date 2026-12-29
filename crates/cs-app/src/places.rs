//! "Add a place": GPS + place names for many photos at once, offline. The work is done by cs-geo (ExifTool,
//! verified backups in `<folder>\.chronosort\place-backups`, undo). Moved from the Tauri app's `places.rs`
//! (2026-11-28).

use crate::{Res, err};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

pub use cs_geo::{Country, Manifest, Names, Place, Region, Report, Target, UndoReport};

/// The place list, unpacked once.
static PLACES: OnceLock<cs_geo::Places> = OnceLock::new();

pub fn places() -> Res<&'static cs_geo::Places> {
    if let Some(p) = PLACES.get() {
        return Ok(p);
    }
    let list = cs_geo::parse_listgeo(&cs_geo::town_list().map_err(err)?);
    if list.is_empty() {
        return Err("The list of places in ChronoSort is damaged.".into());
    }
    Ok(PLACES.get_or_init(|| cs_geo::Places::new(list)))
}

/// The place list if it is loaded already (never waits).
pub fn places_now() -> Option<&'static cs_geo::Places> {
    PLACES.get()
}

/// Load the place list on a worker thread (once); `done` is called when it is there.
pub fn load_places(done: impl FnOnce() + Send + 'static) {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if !STARTED.swap(true, Ordering::SeqCst) {
        std::thread::spawn(move || {
            let _ = places();
            done();
        });
    }
}

#[derive(Clone, Debug)]
pub struct FoundFile {
    pub rel: String,
    pub abs: PathBuf,
    pub kind: cs_model::MediaKind,
    pub has_place: bool,
    /// The map position (latitude, longitude).
    pub gps: Option<(f64, f64)>,
    /// A town, area or country name is in it already.
    pub named: bool,
}

#[derive(Clone, Debug)]
pub struct Folder {
    pub folder: PathBuf,
    pub files: Vec<FoundFile>,
    /// Earlier runs in this folder (for Undo).
    pub runs: Vec<Manifest>,
}

/// Look at a folder: its photos and videos, and which already have a location. Videos and unusual photos are read by ExifTool, the others here.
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
    let mut about = own_look(&media.iter().map(|f| f.abs.as_path()).collect::<Vec<_>>());
    let rest: Vec<&Path> = media
        .iter()
        .map(|f| f.abs.as_path())
        .filter(|p| !about.contains_key(&same_path(&p.to_string_lossy())))
        .collect();
    if !rest.is_empty() {
        about.extend(tool_look(&rest)?);
    }
    let files = media
        .into_iter()
        .map(|f| {
            let a = about.get(&same_path(&f.abs.to_string_lossy())).copied().unwrap_or_default();
            FoundFile {
                rel: f.rel,
                abs: f.abs,
                kind: f.kind,
                has_place: a.position || a.named,
                gps: a.gps,
                named: a.named,
            }
        })
        .collect();
    Ok(Folder { folder: root.to_path_buf(), files, runs: cs_geo::runs(root) })
}

/// What photos say about their place, by path; those that cannot be read here are left out.
fn own_look(files: &[&Path]) -> HashMap<String, About> {
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get().min(8));
    std::thread::scope(|s| {
        let work: Vec<_> = files
            .chunks(files.len().div_ceil(threads).max(1))
            .map(|part| {
                s.spawn(move || {
                    let one = |p: &&Path| Some((same_path(&p.to_string_lossy()), About::own(p)?));
                    part.iter().filter_map(one).collect::<Vec<_>>()
                })
            })
            .collect();
        work.into_iter().filter_map(|w| w.join().ok()).flatten().collect()
    })
}

/// The same with ExifTool, in one go.
fn tool_look(files: &[&Path]) -> Res<HashMap<String, About>> {
    let options = [
        "-charset",
        "filename=utf8",
        "-j",
        "-G0",
        "-n",
        "-GPSLatitude",
        "-GPSLongitude",
        "-GPSCoordinates",
        "-City",
        "-State",
        "-Province-State",
        "-Country",
        "-Country-PrimaryLocationName",
    ];
    let mut et = cs_geo::exiftool::ExifTool::start(&crate::exiftool::path()?).map_err(err)?;
    let mut about = HashMap::new();
    // In parts: ExifTool may take a minute for each.
    for part in files.chunks(200) {
        let args: Vec<String> =
            options.iter().map(ToString::to_string).chain(part.iter().map(|p| p.display().to_string())).collect();
        let text = et.run(&args).map_err(err)?.join("\n");
        let json = text.find('[').zip(text.rfind(']')).filter(|(a, b)| a < b).map_or("[]", |(a, b)| &text[a..=b]);
        // What each file says about its place, by the last part of the tag names ("EXIF:GPSLatitude").
        for v in serde_json::from_str::<Vec<serde_json::Value>>(json).unwrap_or_default() {
            if let Some(p) = v["SourceFile"].as_str() {
                about.insert(same_path(p), About::of(&v));
            }
        }
    }
    Ok(about)
}

#[derive(Clone, Copy, Default)]
struct About {
    /// Some map position is in it, even one that cannot be used.
    position: bool,
    gps: Option<(f64, f64)>,
    named: bool,
}

impl About {
    /// `None`: a file for ExifTool.
    fn own(p: &Path) -> Option<Self> {
        let i = cs_tags::read_file(p).ok()?.filter(|i| !i.unsure)?;
        let x = |space, name| i.xmp.as_ref().and_then(|x| x.text(cs_tags::xmp::space(space), name)).is_some();
        // Town, region, country.
        let iptc = i.iptc.iter().any(|(n, t)| matches!(n, 90 | 95 | 101) && !t.trim().is_empty());
        let named = iptc || ["City", "State", "Country"].iter().any(|n| x("photoshop", n));
        let gps = i.gps().filter(|(la, lo)| la.abs() <= 90.0 && lo.abs() <= 180.0 && (*la, *lo) != (0.0, 0.0));
        Some(Self { position: i.has_gps(), gps, named })
    }

    fn of(v: &serde_json::Value) -> Self {
        let mut a = Self::default();
        let num = |k: &str| v.get(k).and_then(|x| x.as_f64().or_else(|| x.as_str()?.trim().parse().ok()));
        for (k, x) in v.as_object().into_iter().flatten() {
            let text = x.as_str().is_none_or(|s| !s.trim().is_empty());
            match k.rsplit(':').next().unwrap_or("") {
                "GPSLatitude" | "GPSCoordinates" => a.position = true,
                "City" | "State" | "Province-State" | "Country" | "Country-PrimaryLocationName" => a.named |= text,
                _ => {}
            }
        }
        // Composite: with north / south and east / west worked in, and also there for videos.
        a.gps = num("Composite:GPSLatitude")
            .zip(num("Composite:GPSLongitude"))
            .filter(|(la, lo)| la.abs() <= 90.0 && lo.abs() <= 180.0 && (*la, *lo) != (0.0, 0.0));
        a
    }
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
    let jobs: Vec<cs_geo::Job> = rels.iter().filter_map(|r| job(r)).collect();
    cs_geo::apply(crate::exiftool::path().ok(), folder, &jobs, target, &new_run(), progress, cancel).map_err(err)
}

fn job(rel: &str) -> Option<cs_geo::Job> {
    if rel.split('/').any(|c| c == ".." || c.is_empty()) || Path::new(rel).is_absolute() {
        return None;
    }
    let ext = rel.rsplit('.').next().map(str::to_ascii_lowercase);
    let video = matches!(ext.as_deref(), Some("mov" | "mp4" | "m4v" | "3gp"));
    Some(cs_geo::Job { rel: rel.to_string(), video })
}

fn new_run() -> String {
    let (y, mo, d, h, mi, s) = cs_model::civil::from_unix(crate::now_unix());
    format!("{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}")
}

/// Names for photos that have a map position but no place name.
#[derive(Clone, Debug, Default)]
pub struct Plan {
    /// Place names, and the photos (relative paths) that get them; most photos first.
    pub groups: Vec<(Names, Vec<String>)>,
    /// Too far from every town of the list, or too close to a border to be certain.
    pub unknown: Vec<String>,
}

impl Plan {
    pub fn photos(&self) -> usize {
        self.groups.iter().map(|g| g.1.len()).sum()
    }
}

/// Which names the map positions stand for. Nothing is written.
pub fn plan_names(f: &Folder) -> Res<Plan> {
    let list = places()?;
    let mut by: BTreeMap<Names, Vec<String>> = BTreeMap::new();
    let mut plan = Plan::default();
    for x in f.files.iter().filter(|x| !x.named) {
        let Some((lat, lon)) = x.gps else { continue };
        match list.names_at(lat, lon) {
            Some(n) => by.entry(n).or_default().push(x.rel.clone()),
            None => plan.unknown.push(x.rel.clone()),
        }
    }
    plan.groups = by.into_iter().collect();
    plan.groups.sort_by_key(|g| std::cmp::Reverse(g.1.len()));
    Ok(plan)
}

/// Write the planned names (the map positions stay as they are). Undo works like for [`apply`].
pub fn write_names(
    folder: &Path,
    plan: &Plan,
    progress: &(dyn Fn(usize, usize) + Sync),
    cancel: &AtomicBool,
) -> Res<Report> {
    let targets: Vec<(Target, Vec<cs_geo::Job>)> = plan
        .groups
        .iter()
        .map(|(n, rels)| (Target::Names { names: n.clone() }, rels.iter().filter_map(|r| job(r)).collect()))
        .collect();
    let each: Vec<_> = targets.iter().flat_map(|(t, jobs)| jobs.iter().map(move |j| (j, t))).collect();
    let label = "Names from the map positions";
    cs_geo::apply_each(crate::exiftool::path().ok(), folder, &each, label, &new_run(), progress, cancel).map_err(err)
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

    /// Real ExifTool and the real place list: names from positions, south and west included; the position stays.
    #[test]
    fn names_from_positions_and_undo() {
        let d = tempfile::tempdir().unwrap();
        let shot = |n: &str, args: &[&str]| {
            let f = d.path().join(n);
            image::RgbImage::from_pixel(8, 8, image::Rgb([90, 100, 50])).save(&f).unwrap();
            let mut a: Vec<String> = vec!["-overwrite_original".into()];
            a.extend(args.iter().map(|s| s.to_string()));
            a.push(f.display().to_string());
            crate::exiftool::run(&a).unwrap();
            std::fs::read(&f).unwrap()
        };
        let at = |la: &str, ns: &str, lo: &str, ew: &str| {
            [
                format!("-GPSLatitude={la}"),
                format!("-GPSLatitudeRef={ns}"),
                format!("-GPSLongitude={lo}"),
                format!("-GPSLongitudeRef={ew}"),
            ]
        };
        let put = |n: &str, a: [String; 4], more: &[&str]| {
            shot(n, &a.iter().map(String::as_str).chain(more.iter().copied()).collect::<Vec<_>>())
        };
        let before = put("adelaide.jpg", at("34.9205", "S", "138.6070", "E"), &[]);
        put("york.jpg", at("40.7580", "N", "73.9855", "W"), &[]);
        put("sea.jpg", at("30", "S", "100", "W"), &[]);
        put("has_name.jpg", at("48.85", "N", "2.35", "E"), &["-XMP-photoshop:City=Home"]);
        shot("nothing.jpg", &[]);
        let f = scan(d.path()).unwrap();
        let get = |n: &str| f.files.iter().find(|x| x.rel == n).unwrap();
        let g = get("adelaide.jpg").gps.unwrap();
        assert!((g.0 + 34.9205).abs() < 1e-4 && (g.1 - 138.607).abs() < 1e-4, "{g:?}");
        assert!(get("york.jpg").gps.unwrap().1 < -73.9);
        assert!(get("has_name.jpg").named && get("has_name.jpg").has_place);
        assert!(!get("nothing.jpg").has_place && get("nothing.jpg").gps.is_none());
        let p = plan_names(&f).unwrap();
        assert_eq!((p.photos(), p.unknown.as_slice()), (2, &["sea.jpg".to_string()][..]), "{p:?}");
        let r = write_names(d.path(), &p, &|_, _| {}, &AtomicBool::new(false)).unwrap();
        assert_eq!((r.changed, r.failed.len()), (2, 0), "{:?}", r.failed);
        let f = scan(d.path()).unwrap();
        let a = f.files.iter().find(|x| x.rel == "adelaide.jpg").unwrap();
        assert!(a.named && a.gps == Some(g), "the position is untouched");
        let info = crate::meta::read(&a.abs).unwrap();
        let tag = |n: &str| info.tags.iter().find(|t| t.name == n).map(|t| t.value.clone()).unwrap_or_default();
        assert!(tag("City").starts_with("Adelaide"), "{}", tag("City"));
        assert_eq!((tag("State").as_str(), tag("Country").as_str()), ("South Australia", "Australia"));
        assert_eq!(plan_names(&f).unwrap().photos(), 0, "a second time there is nothing to do");
        assert_eq!(undo(d.path(), &r.run).unwrap().restored, 2);
        assert_eq!(std::fs::read(d.path().join("adelaide.jpg")).unwrap(), before);
    }
}
