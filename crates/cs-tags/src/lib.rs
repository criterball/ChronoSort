//! Read and change the information inside JPEG, PNG, WebP, HEIC and TIFF photos and the RAW files of cameras: EXIF, XMP, IPTC and the comment.
//! The picture is never touched: before a result is given back, its picture data is compared with the original.
//! What is too unusual to change safely gives [`Error::Unsupported`], never a guess.

mod args;
mod heic;
mod iptc;
mod jpeg;
mod png;
mod rawtiff;
pub mod tiff;
pub mod video;
mod webp;
pub mod xmp;

use std::collections::BTreeMap;
use tiff::{Dir, Tiff, Value};
use xmp::{Region, Val, Xmp};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Error {
    Damaged(&'static str),
    Unsupported(&'static str),
    TooBig,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Damaged(s) | Self::Unsupported(s) => f.write_str(s),
            Self::TooBig => f.write_str("there is no room for this much information in the photo"),
        }
    }
}
impl std::error::Error for Error {}

/// What to change. Everything that is not named here stays as it is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Edit {
    /// Remove everything except the turn and the colours. Nothing else is looked at then.
    pub strip: bool,
    pub exif: BTreeMap<(Dir, u16), Option<Value>>,
    pub drop: Vec<Dir>,
    /// Short name of the space, name, new value (`None`: remove).
    pub xmp: Vec<(&'static str, String, Option<Val>)>,
    /// Entries to add to a list.
    pub xmp_add: Vec<(&'static str, String, String)>,
    /// Remove all names that begin like this ("" = the whole space).
    pub xmp_drop: Vec<(&'static str, String)>,
    pub regions: Vec<Region>,
    pub region_size: Option<(u32, u32)>,
    /// IPTC fields (record 2) to remove.
    pub iptc_drop: Vec<u8>,
    /// The map position of a video, in degrees (`Some(None)`: remove it).
    pub video_place: Option<Option<(f64, f64)>>,
    /// The JPEG comment; "" removes it.
    pub comment: Option<String>,
}

/// What a photo has inside.
#[derive(Default)]
pub struct Info {
    pub exif: Option<Tiff>,
    pub xmp: Option<Xmp>,
    pub comment: Option<String>,
    /// IPTC fields of record 2: number and text.
    pub iptc: Vec<(u8, String)>,
    /// Width and height as stored.
    pub size: (u32, u32),
    /// There is more in it that could not be read here.
    pub unsure: bool,
}

impl Info {
    pub fn orientation(&self) -> u16 {
        let o = self.exif.as_ref().and_then(|e| e.uint(Dir::Main, 0x0112)).unwrap_or(1);
        if (1..=8).contains(&o) { o as u16 } else { 1 }
    }

    /// Is some map position in it, even one that cannot be used?
    pub fn has_gps(&self) -> bool {
        self.exif.as_ref().is_some_and(|e| e.get(Dir::Gps, 2).is_some())
            || self.xmp.as_ref().is_some_and(|x| x.has(xmp::space("exif"), "GPSLatitude"))
    }

    /// Signed decimal degrees, from EXIF or else from XMP.
    pub fn gps(&self) -> Option<(f64, f64)> {
        self.exif_gps().or_else(|| {
            let one = |n| xmp_degrees(&self.xmp.as_ref()?.text(xmp::space("exif"), n)?);
            Some((one("GPSLatitude")?, one("GPSLongitude")?))
        })
    }

    fn exif_gps(&self) -> Option<(f64, f64)> {
        let e = self.exif.as_ref()?;
        let one = |tag, refs: u16, minus: &str| {
            let v = e.rationals(Dir::Gps, tag)?;
            let part = |i: usize| v.get(i).copied().filter(|x| x.is_finite()).unwrap_or(0.0);
            v.first().filter(|x| x.is_finite())?;
            let d = part(0) + part(1) / 60.0 + part(2) / 3600.0;
            Some(if e.text(Dir::Gps, refs)?.eq_ignore_ascii_case(minus) { -d } else { d })
        };
        Some((one(2, 1, "S")?, one(4, 3, "W")?))
    }
}

/// `34,55.23S` or `34,55,13.8S`
fn xmp_degrees(s: &str) -> Option<f64> {
    let s = s.trim();
    let (n, side) = s.split_at_checked(s.len().checked_sub(1)?)?;
    let mut d = 0.0;
    let mut unit = 1.0;
    for p in n.split(',') {
        d += p.trim().parse::<f64>().ok()? / unit;
        unit *= 60.0;
    }
    match side {
        "N" | "E" => Some(d),
        "S" | "W" => Some(-d),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Jpeg,
    Png,
    Webp,
    Heic,
    /// TIFF and the RAW files that are built like it.
    Tiff,
}

/// By the content, not by the name of the file.
pub fn kind(b: &[u8]) -> Option<Kind> {
    if b.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(Kind::Jpeg)
    } else if b.starts_with(png::SIG) {
        Some(Kind::Png)
    } else if b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WEBP") {
        Some(Kind::Webp)
    } else if heic::is(b) {
        Some(Kind::Heic)
    } else if rawtiff::is(b) {
        Some(Kind::Tiff)
    } else {
        None
    }
}

const FOREIGN: Error = Error::Unsupported("not a kind of photo that ChronoSort can change itself");

pub fn read(b: &[u8]) -> Result<Info, Error> {
    match kind(b).ok_or(FOREIGN)? {
        Kind::Jpeg => jpeg::read(b),
        Kind::Png => png::read(b),
        Kind::Webp => webp::read(b),
        Kind::Heic => heic::read(b),
        Kind::Tiff => rawtiff::read(b),
    }
}

/// Read a file; `None` when it is of another kind. Of a JPEG photo only the start is read, not the picture. TIFF and RAW
/// files are big and have their information anywhere: ExifTool reads them faster.
pub fn read_file(p: &std::path::Path) -> std::io::Result<Option<Info>> {
    use std::io::Read;
    let mut f = std::fs::File::open(p)?;
    let mut b = Vec::new();
    f.by_ref().take(16).read_to_end(&mut b)?;
    let Some(k) = kind(&b).filter(|k| *k != Kind::Tiff) else { return Ok(None) };
    if k == Kind::Jpeg {
        let mut step = 128 << 10;
        while f.by_ref().take(step).read_to_end(&mut b)? as u64 == step {
            if let Ok(i) = read(&b) {
                return Ok(Some(i));
            }
            step *= 4;
        }
    } else {
        f.read_to_end(&mut b)?;
    }
    Ok(read(&b).ok())
}

/// The photo with the changes; `None` when it is like this already.
pub fn apply(b: &[u8], e: &Edit) -> Result<Option<Vec<u8>>, Error> {
    let k = kind(b).ok_or(FOREIGN)?;
    if matches!(e.video_place, Some(Some(_))) {
        return Err(Error::Unsupported("this place is meant for a video"));
    }
    let out = match k {
        Kind::Jpeg => jpeg::apply(b, e),
        Kind::Png => png::apply(b, e),
        Kind::Webp => webp::apply(b, e),
        Kind::Heic => heic::apply(b, e),
        Kind::Tiff => rawtiff::apply(b, e),
    }?;
    let same = |o: &[u8]| match k {
        Kind::Jpeg => jpeg::same_picture(b, o),
        Kind::Png => png::same_picture(b, o),
        Kind::Webp => webp::same_picture(b, o),
        Kind::Heic => heic::same_picture(b, o),
        Kind::Tiff => rawtiff::same_picture(b, o),
    };
    match out {
        Some(o) if o == b => Ok(None),
        Some(o) if !same(&o) => Err(Error::Damaged("the picture would not have stayed the same")),
        o => Ok(o),
    }
}

/// What to do with one block of information.
#[derive(Debug, PartialEq)]
enum New {
    Keep,
    Drop,
    Set(Vec<u8>),
}

impl New {
    fn from(old: Option<&[u8]>, new: Option<Vec<u8>>) -> Self {
        match (old, new) {
            (None, None) => Self::Keep,
            (Some(_), None) => Self::Drop,
            (Some(o), Some(n)) if o == n => Self::Keep,
            (_, Some(n)) => Self::Set(n),
        }
    }
}

fn new_exif(old: Option<&[u8]>, e: &Edit) -> Result<New, Error> {
    if e.strip {
        // Only what is needed to show the photo the same way. A damaged block has nothing worth keeping.
        let mut n = Tiff::new();
        if let Some(t) = old.and_then(|o| Tiff::parse(o).ok()) {
            if let Some(o) = t.uint(Dir::Main, 0x0112).filter(|o| (2..=8).contains(o)) {
                n.change(Dir::Main, &BTreeMap::from([(0x0112, Some(Value::Short(o as u16)))]))?;
            }
            if let Some(g) = t.get(Dir::Exif, 0xA500).filter(|g| g.0 == 5 && g.1.len() == 8) {
                let part = |i: usize| t.long(&g.1[i..]);
                n.change(Dir::Exif, &BTreeMap::from([(0xA500, Some(Value::Rationals(vec![(part(0), part(4))])))]))?;
            }
            if let Some(c) = t.uint(Dir::Exif, 0xA001) {
                n.change(Dir::Exif, &BTreeMap::from([(0xA001, Some(Value::Short(c as u16)))]))?;
            }
            if let Some(i) = t.text(Dir::Interop, 1).filter(|i| i.len() == 3) {
                n.change(
                    Dir::Interop,
                    &BTreeMap::from([(1, Some(Value::Text(i))), (2, Some(Value::Undefined(b"0100".to_vec())))]),
                )?;
            }
        }
        return Ok(New::from(old, (!n.is_empty()).then(|| n.finish())));
    }
    let sets = e.exif.values().any(Option::is_some);
    if e.exif.is_empty() && e.drop.is_empty() || old.is_none() && !sets {
        return Ok(New::Keep);
    }
    let mut t = old.map_or_else(|| Ok(Tiff::new()), Tiff::parse)?;
    edit_exif(&mut t, e)?;
    let empty = t.is_empty();
    Ok(New::from(old, (!empty).then(|| t.finish())))
}

fn edit_exif(t: &mut Tiff, e: &Edit) -> Result<(), Error> {
    for d in &e.drop {
        t.drop_dir(*d)?;
    }
    for d in [Dir::Main, Dir::Exif, Dir::Gps, Dir::Interop, Dir::Thumb] {
        let set: BTreeMap<u16, Option<Value>> =
            e.exif.iter().filter(|x| x.0.0 == d).map(|(k, v)| (k.1, v.clone())).collect();
        if !set.is_empty() {
            t.change(d, &set)?;
        }
    }
    Ok(())
}

fn new_xmp(old: Option<&[u8]>, e: &Edit) -> Result<New, Error> {
    if e.strip {
        return Ok(New::from(old, None));
    }
    let sets = e.xmp.iter().any(|x| x.2.is_some()) || !e.xmp_add.is_empty() || !e.regions.is_empty();
    if old.is_none() && !sets || e.xmp.is_empty() && e.xmp_drop.is_empty() && !sets {
        return Ok(New::Keep);
    }
    let mut x = old.map_or_else(|| Ok(Xmp::new()), Xmp::parse)?;
    let mut touched = false;
    for (p, start) in &e.xmp_drop {
        // Windows writes this address with a slash at the end, other programs without.
        let uri = xmp::space(p).trim_end_matches('/');
        touched |= x.remove(|s, n| s.trim_end_matches('/') == uri && n.starts_with(start.as_str()));
    }
    for (p, name, v) in &e.xmp {
        match v {
            Some(v) => x.set(p, name, v)?,
            None => {
                let uri = xmp::space(p);
                touched |= x.remove(|s, n| s == uri && n == name);
            }
        }
    }
    for (p, name, v) in &e.xmp_add {
        let mut l = x.texts(xmp::space(p), name);
        if !l.contains(v) {
            l.push(v.clone());
            x.set(p, name, &Val::Bag(l))?;
        }
    }
    if !e.regions.is_empty() {
        x.add_regions(&e.regions, e.region_size)?;
    }
    if !sets && !touched {
        return Ok(New::Keep);
    }
    if x.is_empty() {
        return Ok(New::from(old, None));
    }
    let out = x.finish();
    // Our own text must be readable again.
    Xmp::parse(&out)?;
    Ok(New::from(old, Some(out)))
}

/// Read both blocks.
fn info(exif: Option<&[u8]>, xmp: Option<&[u8]>, size: (u32, u32)) -> Info {
    let (e, x) = (exif.map(Tiff::parse), xmp.map(Xmp::parse));
    let unsure = matches!(e, Some(Err(_))) || matches!(x, Some(Err(_)));
    Info { exif: e.and_then(Result::ok), xmp: x.and_then(Result::ok), size, unsure, ..Default::default() }
}

fn be16(b: &[u8], at: usize) -> Option<usize> {
    Some(usize::from(u16::from_be_bytes(b.get(at..at + 2)?.try_into().ok()?)))
}
fn be32(b: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_be_bytes(b.get(at..at.checked_add(4)?)?.try_into().ok()?) as usize)
}
