//! Write the names of people into the photos themselves, so other photo programs show them too. Only when the user
//! asks for it: whoever gets such a photo can read the names.
//!
//! * The names go into the "people in this picture" list (`XMP-iptcExt:PersonInImage`) and, for ordinary picture
//!   files, as a frame around each face (`XMP-mwg-rs:RegionInfo`, the standard of the Metadata Working Group).
//! * Frames are given in parts of the picture *as stored*, before the turn (EXIF orientation), as the standard says.
//! * Frames and names other programs wrote stay as they are.
//! * Each photo is backed up first (verified copy) and one Ctrl+Z puts them all back.

use crate::fileops::{self, Op, Progress, Undo};
use crate::people::FaceSession;
use crate::{Res, err};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// Pictures the decoder shows exactly as stored, apart from the EXIF turn: the frames are certain to fit.
const WITH_FRAMES: &[&str] = &["jpg", "jpeg", "jpe", "png", "webp"];

/// A frame around a face: middle and size, in parts (0..1) of the picture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Frame {
    /// From a box in pixels (left, top, width, height), cut off at the edges of the picture.
    fn new(b: [f32; 4], size: (u32, u32)) -> Option<Self> {
        let (sw, sh) = (f64::from(size.0), f64::from(size.1));
        let [x, y, w, h] = b.map(f64::from);
        let (x0, y0) = ((x / sw).clamp(0.0, 1.0), (y / sh).clamp(0.0, 1.0));
        let (x1, y1) = (((x + w) / sw).clamp(0.0, 1.0), ((y + h) / sh).clamp(0.0, 1.0));
        (x1 > x0 && y1 > y0).then_some(Self { x: (x0 + x1) / 2.0, y: (y0 + y1) / 2.0, w: x1 - x0, h: y1 - y0 })
    }

    /// From the picture as shown to the picture as stored (`o` = EXIF orientation).
    fn stored(self, o: u16) -> Self {
        let Self { x, y, w, h } = self;
        let (x, y) = match o {
            2 => (1.0 - x, y),
            3 => (1.0 - x, 1.0 - y),
            4 => (x, 1.0 - y),
            5 => (y, x),
            6 => (y, 1.0 - x),
            7 => (1.0 - y, 1.0 - x),
            8 => (1.0 - y, x),
            _ => (x, y),
        };
        if (5..=8).contains(&o) { Self { x, y, w: h, h: w } } else { Self { x, y, w, h } }
    }

    /// How much of both frames together is common to them (0..1).
    fn overlap(&self, o: &Self) -> f64 {
        let side = |a: f64, aw: f64, b: f64, bw: f64| {
            ((a + aw / 2.0).min(b + bw / 2.0) - (a - aw / 2.0).max(b - bw / 2.0)).max(0.0)
        };
        let both = side(self.x, self.w, o.x, o.w) * side(self.y, self.h, o.y, o.h);
        let all = self.w * self.h + o.w * o.h - both;
        if all > 0.0 { both / all } else { 0.0 }
    }

    /// The same face? Programs draw their frames differently, so the middle of one in the other counts too.
    fn same_face(&self, o: &Self) -> bool {
        let inside = |a: &Self, b: &Self| (a.x - b.x).abs() < b.w / 4.0 && (a.y - b.y).abs() < b.h / 4.0;
        self.overlap(o) > 0.4 || (inside(self, o) && inside(o, self))
    }
}

/// The named faces of one photo.
#[derive(Clone, Debug)]
pub struct Photo {
    pub path: PathBuf,
    /// Size of the picture the faces were found in, as shown.
    pub size: (u32, u32),
    /// Name, and box in pixels of that picture.
    pub faces: Vec<(String, [f32; 4])>,
}

/// The photos with faces the user has named: `named` = face -> name.
pub fn photos(s: &FaceSession, named: &BTreeMap<usize, String>) -> Vec<Photo> {
    let mut by: BTreeMap<&str, Photo> = BTreeMap::new();
    for (&i, name) in named {
        let (Some(f), Ok(path)) = (s.scan.faces.get(i), s.photo(i)) else { continue };
        let p = by.entry(&f.rel).or_insert(Photo { path, size: f.size, faces: vec![] });
        p.faces.push((name.clone(), f.face.bbox));
    }
    by.into_values().collect()
}

#[derive(Default, Debug)]
pub struct FaceReport {
    pub done: usize,
    /// The names were all in it already.
    pub unchanged: usize,
    /// Faces another name is written at already (by another program, or before a person was renamed): left alone.
    pub other_name: usize,
    /// Names written without a frame around the face (RAW, HEIC and TIFF files).
    pub no_frame: usize,
    pub failed: Vec<(String, String)>,
    pub stopped: bool,
}

/// Text inside ExifTool's `{…}` notation: the special characters get a `|` in front.
fn quoted(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for (i, c) in s.chars().enumerate() {
        if matches!(c, '|' | ',' | '}' | ']') || (i == 0 && matches!(c, '{' | '[')) {
            out.push('|');
        }
        out.push(c);
    }
    out
}

/// What is in the photo already.
#[derive(Default, Debug)]
struct Present {
    people: Vec<String>,
    regions: bool,
    frames: Vec<(String, Option<Frame>)>,
    orientation: u16,
    stored: (u32, u32),
}

fn present(w: &mut cs_geo::writer::Writer, file: &Path) -> Res<Present> {
    if let Ok(Some(i)) = cs_tags::read_file(file)
        && !i.unsure
    {
        return Ok(own_present(&i));
    }
    tool_present(w.tool().map_err(err)?, file)
}

/// The same, read by ExifTool.
fn tool_present(et: &mut cs_geo::exiftool::ExifTool, file: &Path) -> Res<Present> {
    let args = [
        "-charset",
        "filename=utf8",
        "-j",
        "-struct",
        "-n",
        "-XMP-iptcExt:PersonInImage",
        "-XMP-mwg-rs:RegionInfo",
        "-IFD0:Orientation",
        "-File:ImageWidth",
        "-File:ImageHeight",
        "-PNG:ImageWidth",
        "-PNG:ImageHeight",
        "-RIFF:ImageWidth",
        "-RIFF:ImageHeight",
    ];
    let out =
        et.run(&args.map(String::from).into_iter().chain([file.to_string_lossy().into_owned()]).collect::<Vec<_>>());
    let text = out.map_err(err)?.join("\n");
    let (a, b) = text.find('[').zip(text.rfind(']')).filter(|(a, b)| a < b).ok_or("ExifTool gave no answer.")?;
    let v: Value = serde_json::from_str(&text[a..=b]).map_err(err)?;
    let v = v.get(0).ok_or("ExifTool gave no answer.")?;
    Ok(read_present(v))
}

fn own_present(i: &cs_tags::Info) -> Present {
    use cs_tags::xmp::space;
    let mut p = Present { orientation: i.orientation(), stored: i.size, ..Default::default() };
    if let Some(x) = &i.xmp {
        p.people = x.texts(space("Iptc4xmpExt"), "PersonInImage");
        p.regions = x.has(space("mwg-rs"), "Regions");
        let frame = |a: [f64; 4]| Frame { x: a[0], y: a[1], w: a[2], h: a[3] };
        p.frames = x.regions().into_iter().map(|r| (r.name, r.area.map(frame))).collect();
    }
    p
}

fn text_of(v: &Value) -> String {
    // A name such as "1984" comes as a number.
    v.as_str().map_or_else(|| if v.is_null() { String::new() } else { v.to_string() }, str::to_string)
}

fn read_present(v: &Value) -> Present {
    let list = |v: &Value| match v {
        Value::Array(a) => a.clone(),
        Value::Null => vec![],
        one => vec![one.clone()],
    };
    let num = |v: &Value| v.as_f64().or_else(|| v.as_str()?.trim().parse().ok());
    let side = |k: &str| v.get(k).and_then(num).map_or(0, |x| x as u32);
    let info = v.get("RegionInfo");
    let frames = info
        .and_then(|i| i.get("RegionList"))
        .map(list)
        .unwrap_or_default()
        .iter()
        .map(|r| {
            let a = r.get("Area");
            let get = |k: &str| a.and_then(|a| a.get(k)).and_then(num);
            let f = (|| Some(Frame { x: get("X")?, y: get("Y")?, w: get("W")?, h: get("H")? }))();
            (r.get("Name").map(text_of).unwrap_or_default(), f)
        })
        .collect();
    Present {
        people: v.get("PersonInImage").map(list).unwrap_or_default().iter().map(text_of).collect(),
        regions: info.is_some(),
        frames,
        orientation: v.get("Orientation").and_then(num).map_or(1, |x| x as u16),
        stored: (side("ImageWidth"), side("ImageHeight")),
    }
}

/// The ExifTool arguments for one photo (`None` = nothing to write), how many faces have another name already, and
/// whether the frames had to be left out.
fn args_for(p: &Photo, has: &Present) -> Res<(Option<Vec<String>>, usize, bool)> {
    let ext = p.path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let with_frames = WITH_FRAMES.contains(&ext.as_str());
    let mut a: Vec<String> = ["-charset", "filename=utf8", "-overwrite_original", "-P"].map(String::from).to_vec();
    let plain = a.len();
    let mut other = 0;
    let mut people = has.people.clone();
    if with_frames {
        let (w, h) = has.stored;
        let shown = if (5..=8).contains(&has.orientation) { (h, w) } else { (w, h) };
        // The faces were found in this very picture (made smaller): the proportions must be the same.
        let (a1, a2) = (f64::from(shown.0) * f64::from(p.size.1), f64::from(shown.1) * f64::from(p.size.0));
        let slack = f64::from(shown.0.max(shown.1)) * 1.5;
        if w == 0 || h == 0 || p.size.0 == 0 || p.size.1 == 0 || (a1 - a2).abs() > slack {
            return Err("The photo was changed since the faces were found. Please look for the faces again.".into());
        }
    }
    let mut regions = Vec::new();
    for (name, b) in &p.faces {
        let frame = Frame::new(*b, p.size).map(|f| f.stored(has.orientation)).filter(|_| with_frames);
        if let Some(f) = frame {
            let there = has.frames.iter().find(|(_, o)| o.is_some_and(|o| o.same_face(&f)));
            match there {
                Some((n, _)) if !n.is_empty() && n != name => {
                    other += 1;
                    continue;
                }
                Some((n, _)) if n == name => {}
                _ => regions.push(format!(
                    "{{Area={{X={:.6},Y={:.6},W={:.6},H={:.6},Unit=normalized}},Name={},Type=Face}}",
                    f.x,
                    f.y,
                    f.w,
                    f.h,
                    quoted(name)
                )),
            }
        }
        if !people.contains(name) {
            people.push(name.clone());
            a.push(format!("-XMP-iptcExt:PersonInImage+={name}"));
        }
    }
    if !regions.is_empty() {
        if !has.regions {
            let (w, h) = has.stored;
            a.push(format!("-XMP-mwg-rs:RegionAppliedToDimensions={{W={w},H={h},Unit=pixel}}"));
        }
        a.extend(regions.into_iter().map(|r| format!("-XMP-mwg-rs:RegionList+={r}")));
    }
    Ok(((a.len() > plain).then_some(a), other, !with_frames))
}

/// Write the names. Blocking; `emit` is called per photo. What was done before a stop stays, and can be undone.
pub fn write(photos: &[Photo], emit: impl Fn(Progress), cancel: &AtomicBool) -> Res<FaceReport> {
    let mut w = crate::exiftool::writer();
    let run = crate::now_unix().to_string();
    let mut rep = FaceReport::default();
    let mut undo = Vec::new();
    let total = photos.len() as u64;
    for (i, p) in photos.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            rep.stopped = true;
            break;
        }
        let name = p.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        emit(Progress { files_done: i as u64, files_total: total, current: name.clone(), ..Default::default() });
        match write_one(&mut w, p, &run, &mut rep) {
            Ok(Some(u)) => {
                rep.done += 1;
                undo.push(u);
            }
            Ok(None) => rep.unchanged += 1,
            Err(e) => rep.failed.push((name, e)),
        }
    }
    if !undo.is_empty() {
        let n = undo.len();
        fileops::push(Op {
            label: format!("Write names into {n} {}", if n == 1 { "photo" } else { "photos" }),
            undo: Undo::MetaEditedMany(undo),
        });
    }
    Ok(rep)
}

fn write_one(
    w: &mut cs_geo::writer::Writer,
    p: &Photo,
    run: &str,
    rep: &mut FaceReport,
) -> Res<Option<(PathBuf, PathBuf, String)>> {
    fileops::guard(&p.path)?;
    let ext = p.path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    if !crate::meta::WRITABLE.contains(&ext.as_str()) {
        return Err("ChronoSort cannot write into this kind of file.".into());
    }
    let has = present(w, &p.path)?;
    let (args, other, no_frame) = args_for(p, &has)?;
    rep.other_name += other;
    let Some(args) = args else { return Ok(None) };
    let u = crate::meta::write_backed(w, &p.path, &args, run)?;
    rep.no_frame += usize::from(no_frame && u.is_some());
    Ok(u)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_follow_the_turn() {
        // A dot in a stored 4×3 picture, turned upright like the viewer does it, must lead back to where it was.
        let (w, h) = (40u32, 30u32);
        for o in 1..=8u16 {
            let mut img = image::RgbImage::new(w, h);
            for (x, y) in [(5, 4), (6, 4), (5, 5), (6, 5)] {
                img.put_pixel(x, y, image::Rgb([255, 255, 255]));
            }
            let up = cs_thumb::orient(image::DynamicImage::ImageRgb8(img), Some(o)).to_rgb8();
            let lit: Vec<(u32, u32)> = up.enumerate_pixels().filter(|p| p.2.0[0] > 0).map(|p| (p.0, p.1)).collect();
            let (x, y) = (lit.iter().map(|p| p.0).min().unwrap(), lit.iter().map(|p| p.1).min().unwrap());
            let f = Frame::new([x as f32, y as f32, 2.0, 2.0], up.dimensions()).unwrap().stored(o);
            let want = Frame { x: 6.0 / 40.0, y: 5.0 / 30.0, w: 2.0 / 40.0, h: 2.0 / 30.0 };
            for (a, b) in [(f.x, want.x), (f.y, want.y), (f.w, want.w), (f.h, want.h)] {
                assert!((a - b).abs() < 1e-9, "orientation {o}: {f:?} instead of {want:?}");
            }
        }
    }

    /// ExifTool and our own reader must say the same.
    fn both(et: &mut cs_geo::exiftool::ExifTool, f: &Path) -> Present {
        let (a, b) = (tool_present(et, f).unwrap(), own_present(&cs_tags::read_file(f).unwrap().unwrap()));
        assert_eq!(a.people, b.people);
        assert_eq!((a.regions, a.orientation, a.stored), (b.regions, b.orientation, b.stored));
        assert_eq!(format!("{:?}", a.frames), format!("{:?}", b.frames));
        a
    }

    #[test]
    fn special_characters() {
        assert_eq!(quoted("Ann, Bob} |x"), "Ann|, Bob|} ||x");
        assert_eq!(quoted("[Tim]"), "|[Tim|]");
    }

    /// Real ExifTool, on a turned photo: names in, read back, nothing written twice, another program's frame kept,
    /// removed on request, and Undo.
    #[test]
    fn write_read_back_and_undo() {
        let _l = fileops::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("group.jpg");
        image::RgbImage::from_pixel(80, 60, image::Rgb([120, 100, 90])).save(&f).unwrap();
        let path = f.to_string_lossy().into_owned();
        let old = "-XMP-mwg-rs:RegionInfo={AppliedToDimensions={W=80,H=60,Unit=pixel},RegionList=[{Area={X=0.9,Y=0.9,W=0.1,H=0.1,Unit=normalized},Name=Old Friend,Type=Face}]}";
        crate::exiftool::run(&["-overwrite_original", "-Orientation#=6", old, &path].map(String::from)).unwrap();
        let before = std::fs::read(&f).unwrap();
        // Shown upright it is 60×80. One face is at the frame that is there already.
        let odd = "Zoë, the {1st}|x]";
        let p = Photo {
            path: f.clone(),
            size: (60, 80),
            faces: vec![
                (odd.into(), [6.0, 8.0, 12.0, 16.0]),
                ("1984".into(), [30.0, 20.0, 12.0, 16.0]),
                ("Someone".into(), [3.0, 68.0, 6.0, 8.0]),
            ],
        };
        let go = |p: &Photo| write(std::slice::from_ref(p), |_| {}, &AtomicBool::new(false)).unwrap();
        let r = go(&p);
        assert_eq!((r.done, r.other_name, r.failed.len()), (1, 1, 0), "{r:?}");
        let mut et = cs_geo::exiftool::ExifTool::start(&crate::exiftool::path().unwrap()).unwrap();
        let has = both(&mut et, &f);
        assert_eq!(has.people, [odd, "1984"]);
        let names: Vec<&str> = has.frames.iter().map(|x| x.0.as_str()).collect();
        assert_eq!(names, ["Old Friend", odd, "1984"]);
        // Upright middle (12/60, 16/80) = (0.2, 0.2) is stored at (0.2, 0.8).
        let z = has.frames[1].1.unwrap();
        assert!((z.x - 0.2).abs() < 1e-5 && (z.y - 0.8).abs() < 1e-5 && (z.w - 0.2).abs() < 1e-5, "{z:?}");
        assert_eq!(go(&p).unchanged, 1, "nothing is written twice");
        let changed = Photo { size: (80, 80), ..p.clone() };
        assert!(go(&changed).failed[0].1.contains("changed since"));
        // "Remove the names of people" takes them all out.
        assert_eq!(crate::privacy::strip_files(std::slice::from_ref(&f), "people", |_| {}).unwrap().done, 1);
        let none = both(&mut et, &f);
        assert!(none.people.is_empty() && none.frames.is_empty() && none.orientation == 6);
        fileops::undo_for_test(fileops::take_last_for_test()).unwrap();
        fileops::undo_for_test(fileops::take_last_for_test()).unwrap();
        assert_eq!(std::fs::read(&f).unwrap(), before);
    }
}
