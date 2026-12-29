//! Streets for the offline map. An OpenStreetMap extract of a region (`.osm.pbf`) is turned once into a small street
//! file with everything sorted into squares, so only what is in view has to be read.
//! Map data © OpenStreetMap contributors, Open Database Licence (ODbL): the app shows that on the map.

use crate::pbf::{self, Error, varint};
use crate::{SEA, View, project, unproject};
use rayon::prelude::*;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, RwLock};
use tiny_skia::{FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap, Stroke, Transform};

const MAGIC: &[u8; 8] = b"CSSTREE1";
/// Squares: a coarse grid with only the larger roads for wider views, a fine one with everything.
const GRID: [u32; 2] = [8, 12];
/// From this zoom level on the fine squares are used.
const FINE_FROM: f64 = 12.0;
/// From this zoom level on streets are drawn at all.
pub const FROM: f64 = 9.0;
/// Steps per degree (about 10 cm).
const Q: f64 = 1e6;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Hash)]
#[repr(u8)]
enum Class {
    Water,
    Coast,
    Path,
    Rail,
    Service,
    Street,
    Tertiary,
    Secondary,
    Primary,
    Trunk,
    Motorway,
}
use Class::*;
const CLASSES: [Class; 11] = [Water, Coast, Path, Rail, Service, Street, Tertiary, Secondary, Primary, Trunk, Motorway];

impl Class {
    fn of(w: &pbf::Way) -> Option<Class> {
        if let Some(h) = w.get("highway") {
            if w.get("area") == Some("yes") {
                return None;
            }
            return Some(match h.strip_suffix("_link").unwrap_or(h) {
                "motorway" => Motorway,
                "trunk" => Trunk,
                "primary" => Primary,
                "secondary" => Secondary,
                "tertiary" => Tertiary,
                "residential" | "unclassified" | "living_street" | "road" => Street,
                "service" | "pedestrian" => Service,
                "footway" | "path" | "cycleway" | "track" | "steps" | "bridleway" => Path,
                _ => return None,
            });
        }
        if w.get("railway").is_some_and(|r| matches!(r, "rail" | "light_rail" | "tram" | "narrow_gauge")) {
            return Some(Rail);
        }
        match w.get("natural")? {
            "coastline" => Some(Coast),
            "water" => Some(Water),
            _ => None,
        }
    }
    /// The first zoom level it is drawn at.
    fn starts(self) -> f64 {
        match self {
            Motorway | Trunk | Primary | Coast => FROM,
            Secondary => 9.7,
            Tertiary | Rail => 10.7,
            Water => FINE_FROM,
            Street => 12.3,
            Service => 14.0,
            Path => 14.5,
        }
    }
    fn wide(self) -> bool {
        self >= Tertiary || matches!(self, Rail | Coast)
    }
    /// Colour, and width in points at zoom level 12 and 16.
    fn look(self) -> ([u8; 3], f32, f32) {
        match self {
            Motorway => ([0xe6, 0xa8, 0x57], 2.6, 8.0),
            Trunk => ([0xd8, 0xa8, 0x66], 2.3, 7.5),
            Primary => ([0xc9, 0xb1, 0x7c], 2.0, 7.0),
            Secondary => ([0xb5, 0xab, 0x8d], 1.6, 6.0),
            Tertiary => ([0xa6, 0xa8, 0xa2], 1.3, 5.5),
            Street => ([0x93, 0x9c, 0xa2], 0.8, 4.5),
            Service => ([0x7d, 0x87, 0x8d], 0.5, 2.5),
            Path => ([0x7c, 0x86, 0x74], 0.5, 1.4),
            Rail => ([0x2c, 0x33, 0x38], 1.0, 1.8),
            Coast => ([0xc3, 0xcc, 0xd4], 1.0, 1.4),
            Water => (SEA, 0.0, 0.0),
        }
    }
}

fn square(grid: u32, x: f64, y: f64) -> (u32, u32) {
    let n = f64::from(1u32 << grid);
    let f = |v: f64| ((v + 180.0) / 360.0 * n).clamp(0.0, n - 1.0) as u32;
    (f(x), f(y))
}

fn put(out: &mut Vec<u8>, mut n: u64) {
    while n > 127 {
        out.push(n as u8 | 128);
        n >>= 7;
    }
    out.push(n as u8);
}
fn put_signed(out: &mut Vec<u8>, n: i64) {
    put(out, ((n << 1) ^ (n >> 63)) as u64);
}
fn get_signed(b: &mut &[u8]) -> Option<i64> {
    let n = varint(b)?;
    Some((n >> 1) as i64 ^ -((n & 1) as i64))
}
fn pack(b: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    z.write_all(b)?;
    z.finish()
}

type Point = (i32, i32);
type Key = (u8, u32, u32);

/// The lines of one square while it is made.
#[derive(Default)]
struct Making {
    names: Vec<u32>,
    lines: Vec<u8>,
}
impl Making {
    fn add(&mut self, class: Class, name: Option<u32>, line: &[Point]) {
        let n = name.map_or(0, |n| match self.names.iter().position(|x| *x == n) {
            Some(i) => i + 1,
            None => {
                self.names.push(n);
                self.names.len()
            }
        });
        self.lines.push(class as u8);
        put(&mut self.lines, n as u64);
        put(&mut self.lines, line.len() as u64);
        let mut last = (0, 0);
        for p in line {
            put_signed(&mut self.lines, i64::from(p.0) - i64::from(last.0));
            put_signed(&mut self.lines, i64::from(p.1) - i64::from(last.1));
            last = *p;
        }
    }
}

/// What a finished street file is about.
#[derive(Clone, Debug, PartialEq)]
pub struct About {
    pub name: String,
    pub file: PathBuf,
    pub streets: u64,
    pub bytes: u64,
}

struct Line {
    class: Class,
    name: Option<u32>,
    nodes: Vec<i64>,
}

/// Turn an extract into a street file. `progress` gets 0.0 to 1.0. An unfinished file is removed.
pub fn convert(
    pbf: &Path,
    out: &Path,
    name: &str,
    progress: &(dyn Fn(f32) + Sync),
    stop: &AtomicBool,
) -> Result<About, Error> {
    let part = out.with_extension("part");
    let r = make(pbf, &part, name, progress, stop).and_then(|n| {
        std::fs::rename(&part, out)?;
        Ok(n)
    });
    match r {
        Ok(streets) => Ok(About {
            name: name.into(),
            file: out.into(),
            streets,
            bytes: std::fs::metadata(out).map_or(0, |m| m.len()),
        }),
        Err(e) => {
            let _ = std::fs::remove_file(&part);
            Err(e)
        }
    }
}

fn make(pbf: &Path, out: &Path, name: &str, progress: &(dyn Fn(f32) + Sync), stop: &AtomicBool) -> Result<u64, Error> {
    let mut f = BufReader::new(File::open(pbf)?);
    let blocks = pbf::blocks(&mut f)?;
    let f = Mutex::new(f);
    let done = AtomicUsize::new(0);
    // One reader for the drive, many for the unpacking.
    let block = |&(at, len): &(u64, usize), base: f32, share: f32| -> Result<Vec<u8>, Error> {
        if stop.load(Relaxed) {
            return Err(Error::Stopped);
        }
        let mut b = vec![0; len];
        {
            let mut f = f.lock().unwrap_or_else(|e| e.into_inner());
            f.seek(SeekFrom::Start(at))?;
            f.read_exact(&mut b)?;
        }
        let n = done.fetch_add(1, Relaxed) % blocks.len();
        progress(base + share * n as f32 / blocks.len() as f32);
        pbf::unpack(&b)
    };
    // 0) Water areas made of several lines. They are at the end of the file.
    let mut areas: Vec<Vec<i64>> = Vec::new();
    for b in blocks.iter().rev() {
        match pbf::water_areas(&block(b, 0.0, 0.0)?)? {
            Some(v) => areas.extend(v),
            None => break,
        }
    }
    done.store(0, Relaxed);
    let parts: HashSet<i64> = areas.iter().flatten().copied().collect();
    // 1) The lines, and which nodes they need.
    type Named = (Class, Option<String>, Vec<i64>);
    type Found = (Vec<Named>, Vec<(i64, Vec<i64>)>);
    let found: Vec<Found> = blocks
        .par_iter()
        .map(|b| {
            let mut v = Vec::new();
            let mut shore = Vec::new();
            pbf::ways(&block(b, 0.0, 0.45)?, |w| {
                let part = parts.contains(&w.id);
                if part {
                    shore.push((w.id, w.nodes()?));
                }
                if let Some(c) = Class::of(&w).filter(|c| *c != Water || !part) {
                    let nodes = w.nodes()?;
                    let closed = nodes.len() > 3 && nodes.first() == nodes.last();
                    if nodes.len() > 1 && (c != Water || closed) {
                        let label =
                            if matches!(c, Coast | Rail | Water) { None } else { w.get("name").or(w.get("ref")) };
                        v.push((c, label.map(str::to_string), nodes));
                    }
                }
                Ok(())
            })?;
            Ok((v, shore))
        })
        .collect::<Result<_, Error>>()?;
    let mut names: Vec<String> = Vec::new();
    let mut lines = Vec::new();
    {
        let mut index: HashMap<String, u32> = HashMap::new();
        let mut shore: HashMap<i64, Vec<i64>> = HashMap::new();
        let mut all = Vec::new();
        for (v, s) in found {
            all.extend(v);
            shore.extend(s);
        }
        for a in &areas {
            let ways = a.iter().filter_map(|w| shore.get(w)).cloned().collect();
            lines.extend(rings(ways).into_iter().map(|nodes| Line { class: Water, name: None, nodes }));
        }
        for (class, name, nodes) in all {
            let name = name.map(|n| {
                *index.entry(n).or_insert_with_key(|n| {
                    names.push(n.clone());
                    names.len() as u32 - 1
                })
            });
            lines.push(Line { class, name, nodes });
        }
    }
    if lines.is_empty() {
        return Err(Error::Bad("there are no streets in it"));
    }
    let mut ids: Vec<i64> = lines.iter().flat_map(|l| l.nodes.iter().copied()).collect();
    ids.par_sort_unstable();
    ids.dedup();
    // 2) Where those nodes are.
    done.store(0, Relaxed);
    let places: Vec<Vec<(u32, Point)>> = blocks
        .par_iter()
        .map(|b| {
            let mut v = Vec::new();
            pbf::nodes(&block(b, 0.45, 0.45)?, |id, lon, lat| {
                if let Ok(i) = ids.binary_search(&id) {
                    v.push((i as u32, (lon / 10, lat / 10)));
                }
            })?;
            Ok(v)
        })
        .collect::<Result<_, Error>>()?;
    const NONE: Point = (i32::MAX, i32::MAX);
    let mut at = vec![NONE; ids.len()];
    for (i, p) in places.into_iter().flatten() {
        at[i as usize] = p;
    }
    // 3) Into the squares.
    let mut squares: BTreeMap<Key, Making> = BTreeMap::new();
    let mut streets = 0;
    let mut bounds = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
    for l in &lines {
        if stop.load(Relaxed) {
            return Err(Error::Stopped);
        }
        // Nodes just over the border of the extract may be missing.
        let line: Vec<Point> =
            l.nodes.iter().filter_map(|n| ids.binary_search(n).ok()).map(|i| at[i]).filter(|p| *p != NONE).collect();
        if line.len() < 2 || (l.class == Water && line.len() < l.nodes.len()) {
            continue;
        }
        streets += u64::from(l.class > Coast);
        for p in &line {
            bounds = [bounds[0].min(p.0), bounds[1].min(p.1), bounds[2].max(p.0), bounds[3].max(p.1)];
        }
        for (g, &grid) in GRID.iter().enumerate() {
            if g == 0 && !l.class.wide() {
                continue;
            }
            let sq = |p: &Point| {
                let (x, y) = project(f64::from(p.0) / Q, f64::from(p.1) / Q);
                square(grid, x, y)
            };
            let mut into = |s: (u32, u32), part: &[Point]| {
                squares.entry((g as u8, s.0, s.1)).or_default().add(l.class, l.name, part);
            };
            if l.class == Water {
                let n = f64::from(1u32 << grid);
                let flat: Vec<(f64, f64)> = line
                    .iter()
                    .map(|p| project(f64::from(p.0) / Q, f64::from(p.1) / Q))
                    .map(|p| ((p.0 + 180.0) / 360.0 * n, (p.1 + 180.0) / 360.0 * n))
                    .collect();
                split(&flat, |x, y, ring| {
                    let ring: Vec<Point> = ring
                        .iter()
                        .map(|p| unproject(p.0 / n * 360.0 - 180.0, p.1 / n * 360.0 - 180.0))
                        .map(|p| ((p.0 * Q).round() as i32, (p.1 * Q).round() as i32))
                        .collect();
                    into((x, y), &ring);
                });
                continue;
            }
            let all: Vec<(u32, u32)> = line.iter().map(sq).collect();
            // Lines are cut where they leave a square; the piece that crosses over goes to both sides.
            let mut start = 0;
            for i in 1..line.len() {
                if all[i] == all[i - 1] {
                    continue;
                }
                into(all[i - 1], &line[start..=i]);
                start = i - 1;
                let (a, b) = (all[i - 1], all[i]);
                for x in a.0.min(b.0)..=a.0.max(b.0) {
                    for y in a.1.min(b.1)..=a.1.max(b.1) {
                        if (x, y) != a && (x, y) != b {
                            into((x, y), &line[i - 1..=i]);
                        }
                    }
                }
            }
            into(all[line.len() - 1], &line[start..]);
        }
    }
    progress(0.95);
    // 4) Write them, and the list of them at the end.
    let mut o = std::io::BufWriter::new(File::create(out)?);
    o.write_all(MAGIC)?;
    let packed: Vec<(Key, Vec<u8>)> = squares
        .into_par_iter()
        .map(|(k, m)| {
            let mut b = Vec::new();
            put(&mut b, m.names.len() as u64);
            for n in &m.names {
                put(&mut b, names[*n as usize].len() as u64);
                b.extend(names[*n as usize].as_bytes());
            }
            b.extend(&m.lines);
            Ok((k, pack(&b)?))
        })
        .collect::<Result<_, Error>>()?;
    let mut list = Vec::new();
    put(&mut list, name.len() as u64);
    list.extend(name.as_bytes());
    put(&mut list, streets);
    for b in bounds {
        put_signed(&mut list, i64::from(b));
    }
    put(&mut list, packed.len() as u64);
    let mut at = MAGIC.len() as u64;
    for ((g, x, y), b) in &packed {
        o.write_all(b)?;
        for n in [u64::from(*g), u64::from(*x), u64::from(*y), b.len() as u64] {
            put(&mut list, n);
        }
        at += b.len() as u64;
    }
    let list = pack(&list)?;
    o.write_all(&list)?;
    o.write_all(&at.to_le_bytes())?;
    o.write_all(MAGIC)?;
    o.into_inner().map_err(|e| Error::Io(e.into_error()))?.sync_all()?;
    progress(1.0);
    Ok(streets)
}

/// Join lines at their ends to closed rings; what does not close (cut off at the border of the extract) is left out.
fn rings(mut ways: Vec<Vec<i64>>) -> Vec<Vec<i64>> {
    ways.retain(|w| w.len() > 1);
    let mut out = Vec::new();
    while let Some(mut r) = ways.pop() {
        while r.first() != r.last() {
            let end = r.last().copied();
            let Some(i) = ways.iter().position(|w| w.first().copied() == end || w.last().copied() == end) else {
                break;
            };
            let mut w = ways.swap_remove(i);
            if w.first().copied() != end {
                w.reverse();
            }
            r.extend(&w[1..]);
        }
        if r.len() > 3 && r.first() == r.last() {
            out.push(r);
        }
    }
    out
}

type Flat = (f64, f64);

/// Cut a ring into the squares it touches (one unit = one square).
fn split(ring: &[Flat], mut into: impl FnMut(u32, u32, &[Flat])) {
    let range = |r: &[Flat], f: fn(&Flat) -> f64| {
        let lo = r.iter().map(f).fold(f64::MAX, f64::min).max(0.0);
        let hi = r.iter().map(f).fold(0.0, f64::max);
        lo as u32..=hi as u32
    };
    for x in range(ring, |p| p.0) {
        let (a, b) = (f64::from(x), f64::from(x) + 1.0);
        let strip = half(&half(ring, |p| p.0 - a), |p| b - p.0);
        if strip.len() < 3 {
            continue;
        }
        for y in range(&strip, |p| p.1) {
            let (a, b) = (f64::from(y), f64::from(y) + 1.0);
            let part = half(&half(&strip, |p| p.1 - a), |p| b - p.1);
            if part.len() > 2 {
                into(x, y, &part);
            }
        }
    }
}

/// The part of a ring where `side` is not negative.
fn half(r: &[Flat], side: impl Fn(&Flat) -> f64) -> Vec<Flat> {
    let mut v = Vec::with_capacity(r.len());
    for (i, b) in r.iter().enumerate() {
        let a = &r[(i + r.len() - 1) % r.len()];
        let (sa, sb) = (side(a), side(b));
        if (sa < 0.0) != (sb < 0.0) {
            let t = sa / (sa - sb);
            v.push((a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t));
        }
        if sb >= 0.0 {
            v.push(*b);
        }
    }
    v
}

struct Piece {
    class: Class,
    /// 0: none.
    name: u32,
    line: Vec<Point>,
}
#[derive(Default)]
struct Square {
    names: Vec<String>,
    lines: Vec<Piece>,
}

fn read_square(b: &[u8]) -> Option<Square> {
    let mut raw = Vec::new();
    flate2::read::ZlibDecoder::new(b).read_to_end(&mut raw).ok()?;
    let b = &mut &raw[..];
    let mut s = Square::default();
    for _ in 0..varint(b)? {
        s.names.push(text(b)?);
    }
    while !b.is_empty() {
        let class = *CLASSES.get(varint(b)? as usize)?;
        let name = varint(b)? as u32;
        let (mut x, mut y) = (0i64, 0i64);
        let mut line = Vec::new();
        for _ in 0..varint(b)? {
            x += get_signed(b)?;
            y += get_signed(b)?;
            line.push((i32::try_from(x).ok()?, i32::try_from(y).ok()?));
        }
        s.lines.push(Piece { class, name, line });
    }
    Some(s)
}
fn text(b: &mut &[u8]) -> Option<String> {
    let n = usize::try_from(varint(b)?).ok()?;
    let (t, rest) = b.split_at_checked(n)?;
    *b = rest;
    String::from_utf8(t.to_vec()).ok()
}

/// A street file that is open.
pub struct Streets {
    pub about: About,
    /// West, south, east, north in degrees.
    pub bounds: [f64; 4],
    index: HashMap<Key, (u64, usize)>,
    file: Mutex<File>,
    /// The squares used last.
    ready: Mutex<Vec<(Key, Arc<Square>)>>,
}

impl Streets {
    pub fn open(path: &Path) -> Result<Self, Error> {
        const BAD: Error = Error::Bad("it is not a street file of ChronoSort, or it is damaged");
        let mut f = File::open(path)?;
        let size = f.metadata()?.len();
        let mut end = [0; 16];
        if size < 24 {
            return Err(BAD);
        }
        f.seek(SeekFrom::End(-16))?;
        f.read_exact(&mut end)?;
        let (at, magic) = end.split_at(8);
        let at = u64::from_le_bytes(at.try_into().map_err(|_| BAD)?);
        if magic != MAGIC || at > size - 16 {
            return Err(BAD);
        }
        f.seek(SeekFrom::Start(at))?;
        let mut z = vec![0; (size - 16 - at) as usize];
        f.read_exact(&mut z)?;
        let mut raw = Vec::new();
        flate2::read::ZlibDecoder::new(&z[..]).read_to_end(&mut raw).map_err(|_| BAD)?;
        let b = &mut &raw[..];
        let mut read = || {
            let (name, streets) = (text(b)?, varint(b)?);
            let mut e = [0.0; 4];
            for x in &mut e {
                *x = get_signed(b)? as f64 / Q;
            }
            let mut index = HashMap::new();
            let mut at = MAGIC.len() as u64;
            for _ in 0..varint(b)? {
                let (g, x, y, n) = (varint(b)?, varint(b)?, varint(b)?, varint(b)?);
                index.insert((g as u8, x as u32, y as u32), (at, usize::try_from(n).ok()?));
                at = at.checked_add(n)?;
            }
            (at <= size).then_some((About { name, file: path.into(), streets, bytes: size }, e, index))
        };
        let (about, bounds, index) = read().ok_or(BAD)?;
        Ok(Self { about, bounds, index, file: Mutex::new(f), ready: Mutex::default() })
    }

    fn square(&self, k: Key) -> Option<Arc<Square>> {
        let &(at, len) = self.index.get(&k)?;
        {
            let mut r = self.ready.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(i) = r.iter().position(|x| x.0 == k) {
                let x = r.remove(i);
                let s = x.1.clone();
                r.push(x);
                return Some(s);
            }
        }
        let mut b = vec![0; len];
        {
            let mut f = self.file.lock().unwrap_or_else(|e| e.into_inner());
            f.seek(SeekFrom::Start(at)).ok()?;
            f.read_exact(&mut b).ok()?;
        }
        let s = Arc::new(read_square(&b).unwrap_or_default());
        let mut r = self.ready.lock().unwrap_or_else(|e| e.into_inner());
        if r.len() >= 64 {
            r.remove(0);
        }
        r.push((k, s.clone()));
        Some(s)
    }

    /// Is this place inside the box of the region?
    pub fn covers(&self, lon: f64, lat: f64) -> bool {
        let b = self.bounds;
        (b[0]..=b[2]).contains(&lon) && (b[1]..=b[3]).contains(&lat)
    }

    /// The squares that a part of the map plane touches.
    fn seen(&self, grid: usize, e: [f64; 4]) -> Vec<Arc<Square>> {
        let (a, b) = (square(GRID[grid], e[0], e[1]), square(GRID[grid], e[2], e[3]));
        let mut v = Vec::new();
        for x in a.0..=b.0 {
            for y in a.1..=b.1 {
                v.extend(self.square((grid as u8, x, y)));
            }
        }
        v
    }
}

static ALL: RwLock<Vec<Arc<Streets>>> = RwLock::new(Vec::new());

/// The street files in use now.
pub fn all() -> Vec<Arc<Streets>> {
    ALL.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Use the street files of a folder (after one was added or removed, too). Returns those that cannot be read.
pub fn load(dir: &Path) -> Vec<(PathBuf, String)> {
    let mut bad = Vec::new();
    let mut v = Vec::new();
    let files = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path());
    for p in files.filter(|p| p.extension().is_some_and(|x| x == "streets")) {
        match Streets::open(&p) {
            Ok(s) => v.push(Arc::new(s)),
            Err(e) => bad.push((p, e.to_string())),
        }
    }
    v.sort_by(|a, b| a.about.name.cmp(&b.about.name));
    *ALL.write().unwrap_or_else(|e| e.into_inner()) = v;
    bad
}

/// Let go of the files (before one is deleted).
pub fn close() {
    ALL.write().unwrap_or_else(|e| e.into_inner()).clear();
}

/// The street file for the middle of a view, when it is close enough for streets.
pub(crate) fn at(v: &View) -> bool {
    let (lon, lat) = unproject(v.x, v.y);
    v.level() + 0.5 >= FROM && all().iter().any(|s| s.covers(lon, lat))
}

fn edges(v: &View, w: f64, h: f64) -> [f64; 4] {
    let (hw, hh) = (w / 2.0 * v.scale, h / 2.0 * v.scale);
    [v.x - hw, v.y - hh, v.x + hw, v.y + hh]
}

fn in_view(v: &View, w: f64, h: f64, level: f64) -> Vec<Arc<Square>> {
    if level < FROM {
        return Vec::new();
    }
    let grid = usize::from(level >= FINE_FROM);
    all().iter().flat_map(|s| s.seen(grid, edges(v, w, h))).collect()
}

fn pixels(p: &Point, v: &View, w: f64, h: f64) -> (f32, f32) {
    let (x, y) = v.pixel(f64::from(p.0) / Q, f64::from(p.1) / Q, w, h);
    (x as f32, y as f32)
}

/// Are there fine squares for this view? Then the coarse rivers and roads of the world map only disturb.
pub(crate) fn fine(v: &View) -> bool {
    v.level() + 0.5 >= FINE_FROM && at(v)
}

/// Put land and sea right with the exact coast line. Along each row of pixels, a coast line that is crossed tells on
/// which side the land is (OpenStreetMap: always on the left of its direction).
pub(crate) fn coast(pic: &mut Pixmap, v: &View, land: [u8; 3], keep: [u8; 3]) {
    let (w, h) = (pic.width() as usize, pic.height() as usize);
    let (fw, fh) = (w as f64, h as f64);
    let mut rows: Vec<Vec<(f32, bool)>> = vec![Vec::new(); h];
    // 0: not known, 1: land, 2: sea.
    let mut mask = vec![0u8; w * h];
    let e = edges(v, fw, fh);
    let (a, b) = (square(GRID[1], e[0], e[1]), square(GRID[1], e[2], e[3]));
    let unit = 360.0 / f64::from(1u32 << GRID[1]);
    for s in all() {
        for (x, y) in (a.0..=b.0).flat_map(|x| (a.1..=b.1).map(move |y| (x, y))) {
            let Some(q) = s.square((1, x, y)) else { continue };
            let mut any = false;
            for l in q.lines.iter().filter(|l| l.class == Coast).flat_map(|l| l.line.windows(2)) {
                any = true;
                let (a, b) = (pixels(&l[0], v, fw, fh), pixels(&l[1], v, fw, fh));
                let (top, low) = (a.1.min(b.1), a.1.max(b.1));
                // Rows whose middle is in [top, low).
                let r = |y: f32| (y - 0.5).ceil().clamp(0.0, h as f32) as usize;
                for (y, row) in rows.iter_mut().enumerate().take(r(low)).skip(r(top)) {
                    let t = (y as f32 + 0.5 - a.1) / (b.1 - a.1);
                    // Upwards: land on the left, sea on the right.
                    row.push((a.0 + (b.0 - a.0) * t, b.1 < a.1));
                }
            }
            if !any && q.lines.iter().any(|l| l.class >= Service) {
                let px = |c: u32, mid: f64, half: f64, most: usize| {
                    (((f64::from(c) * unit - 180.0 - mid) / v.scale + half).round().clamp(0.0, most as f64)) as usize
                };
                let (x0, x1) = (px(x, v.x, fw / 2.0, w), px(x + 1, v.x, fw / 2.0, w));
                for y in px(y, v.y, fh / 2.0, h)..px(y + 1, v.y, fh / 2.0, h) {
                    mask[y * w + x0..y * w + x1].fill(1);
                }
            }
        }
    }
    let mut ends: Vec<Option<(u8, u8)>> = Vec::with_capacity(h);
    for (row, out) in rows.iter_mut().zip(mask.chunks_mut(w)) {
        row.sort_by(|a, b| a.0.total_cmp(&b.0));
        // A piece that crosses into the next square is in both.
        row.dedup_by(|a, b| a.1 == b.1 && (a.0 - b.0).abs() < 0.01);
        let left = |c: &(f32, bool)| if c.1 { 1 } else { 2 };
        let right = |c: &(f32, bool)| if c.1 { 2 } else { 1 };
        let at = |x: f32| x.round().clamp(0.0, w as f32) as usize;
        let (Some(first), Some(last)) = (row.first(), row.last()) else {
            ends.push(None);
            continue;
        };
        ends.push(Some((left(first), right(last))));
        out[..at(first.0)].fill(left(first));
        out[at(last.0)..].fill(right(last));
        for p in row.windows(2) {
            // When both ends disagree, a piece of the coast is missing: leave it as it is.
            if right(&p[0]) == left(&p[1]) {
                out[at(p[0].0)..at(p[1].0)].fill(right(&p[0]));
            }
        }
    }
    // Rows without a crossing are like the outside of the nearest row that has one.
    let known: Vec<usize> = (0..h).filter(|&y| ends[y].is_some()).collect();
    for y in (0..h).filter(|&y| ends[y].is_none()) {
        let i = known.partition_point(|&k| k < y);
        let near = [i.checked_sub(1).map(|i| known[i]), known.get(i).copied()];
        let Some(k) = near.into_iter().flatten().min_by_key(|k| k.abs_diff(y)) else { break };
        let Some((l, r)) = ends[k] else { continue };
        for x in 0..w {
            if mask[y * w + x] == 0 {
                mask[y * w + x] = if l == r { l } else { mask[k * w + x] };
            }
        }
    }
    for (p, m) in pic.data_mut().as_chunks_mut::<4>().0.iter_mut().zip(&mask) {
        match m {
            2 => p[..3].copy_from_slice(&SEA),
            1 if p[..3] != keep => p[..3].copy_from_slice(&land),
            _ => {}
        }
    }
}

/// Draw the streets over the map.
pub(crate) fn draw(pic: &mut Pixmap, v: &View, points: f32) {
    let (w, h) = (f64::from(pic.width()), f64::from(pic.height()));
    let level = v.level() + 0.5;
    let near = View { scale: v.scale * f64::from(points), ..*v }.level();
    let squares = in_view(v, w, h, level);
    if squares.is_empty() {
        return;
    }
    let mut paths: Vec<PathBuilder> = CLASSES.iter().map(|_| PathBuilder::new()).collect();
    for p in squares.iter().flat_map(|s| &s.lines).filter(|p| p.class.starts() <= level) {
        let path = &mut paths[p.class as usize];
        let mut last = (f32::MAX, f32::MAX);
        for (i, q) in p.line.iter().enumerate() {
            let q = pixels(q, v, w, h);
            if i == 0 {
                path.move_to(q.0, q.1);
            } else if (q.0 - last.0).abs().max((q.1 - last.1).abs()) >= 0.7 || i + 1 == p.line.len() {
                path.line_to(q.0, q.1);
            } else {
                continue;
            }
            last = q;
        }
        if p.class == Water {
            path.close();
        }
    }
    let paths: Vec<_> = paths.into_iter().map(PathBuilder::finish).collect();
    let grow = ((near - 12.0) / 4.0).clamp(-0.4, 1.6) as f32;
    // First a dark edge under all streets, so they stand out, then the streets, small ones first.
    for edge in [true, false] {
        for (c, path) in CLASSES.iter().zip(&paths) {
            let Some(path) = path else { continue };
            let (rgb, far, close) = c.look();
            let mut paint = Paint::default();
            paint.set_color_rgba8(rgb[0], rgb[1], rgb[2], 255);
            if *c == Water {
                if edge {
                    pic.fill_path(path, &paint, FillRule::EvenOdd, Transform::identity(), None);
                }
                continue;
            }
            let mut width = (far + (close - far) * grow).max(far * 0.6) * points;
            if edge {
                if *c < Street || width < 2.0 * points {
                    continue;
                }
                paint.set_color_rgba8(0x39, 0x42, 0x48, 255);
                width += 1.6 * points;
            }
            let stroke = Stroke { width, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Default::default() };
            pic.stroke_path(path, &paint, &stroke, Transform::identity(), None);
        }
    }
}

/// A street name to write on the map: its middle in points and the slope of the text.
#[derive(Clone, Debug, PartialEq)]
pub struct Label {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub angle: f32,
}

/// Names for the streets in view (`w` × `h` points), each once, where there is room for it.
pub fn labels(v: &View, w: f64, h: f64) -> Vec<Label> {
    let level = v.level();
    if level < 13.0 {
        return Vec::new();
    }
    struct Best {
        class: Class,
        len: f32,
        label: Label,
    }
    let mut best: HashMap<String, Best> = HashMap::new();
    for s in in_view(v, w, h, level) {
        for p in s.lines.iter().filter(|p| p.name > 0 && p.class.starts() <= level) {
            let Some(name) = s.names.get(p.name as usize - 1) else { continue };
            let dots: Vec<(f32, f32)> = p.line.iter().map(|q| pixels(q, v, w, h)).collect();
            for (a, b) in straight(&dots) {
                let Some((a, b)) = clip(a, b, w as f32, h as f32) else { continue };
                let (dx, dy) = (b.0 - a.0, b.1 - a.1);
                let len = dx.hypot(dy);
                if len < name.chars().count() as f32 * 6.0 || best.get(name).is_some_and(|x| x.len >= len) {
                    continue;
                }
                // Never upside down.
                let angle = if dx < 0.0 { (-dy).atan2(-dx) } else { dy.atan2(dx) };
                let label = Label { text: name.clone(), x: (a.0 + b.0) / 2.0, y: (a.1 + b.1) / 2.0, angle };
                best.insert(name.clone(), Best { class: p.class, len, label });
            }
        }
    }
    let mut v: Vec<Best> = best.into_values().collect();
    v.sort_by(|a, b| (b.class, &a.label.text).cmp(&(a.class, &b.label.text)));
    let mut taken: Vec<(f32, f32, f32)> = Vec::new();
    let mut out = Vec::new();
    for b in v {
        let l = b.label;
        // Room for each name: a row of circles along the text.
        let half = l.text.chars().count() as f32 * 3.6;
        let spots: Vec<(f32, f32, f32)> = (-4..=4)
            .map(|i| i as f32 / 4.0 * half)
            .map(|d| (l.x + d * l.angle.cos(), l.y + d * l.angle.sin(), 9.0f32.max(half / 7.0)))
            .collect();
        let hit = spots.iter().any(|a| taken.iter().any(|t| (a.0 - t.0).hypot(a.1 - t.1) < a.2 + t.2));
        if !hit && out.len() < 80 {
            taken.extend(spots);
            out.push(l);
        }
    }
    out
}

/// The longest nearly straight stretches of a line, from each of its points on.
fn straight(dots: &[(f32, f32)]) -> impl Iterator<Item = ((f32, f32), (f32, f32))> + '_ {
    let far = |a: (f32, f32), b: (f32, f32)| (b.0 - a.0).hypot(b.1 - a.1);
    (0..dots.len().saturating_sub(1)).map(move |i| {
        let (mut way, mut end) = (0.0, i + 1);
        for j in i + 1..dots.len().min(i + 40) {
            way += far(dots[j - 1], dots[j]);
            if way > far(dots[i], dots[j]) * 1.01 + 0.5 {
                break;
            }
            end = j;
        }
        (dots[i], dots[end])
    })
}

/// The part of a line that is inside the picture.
fn clip(a: (f32, f32), b: (f32, f32), w: f32, h: f32) -> Option<((f32, f32), (f32, f32))> {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let (mut t0, mut t1) = (0.0f32, 1.0f32);
    for (p, q) in [(-dx, a.0), (dx, w - a.0), (-dy, a.1), (dy, h - a.1)] {
        if p == 0.0 {
            if q < 0.0 {
                return None;
            }
        } else if p < 0.0 {
            t0 = t0.max(q / p);
        } else {
            t1 = t1.min(q / p);
        }
    }
    (t0 < t1).then_some(((a.0 + dx * t0, a.1 + dy * t0), (a.0 + dx * t1, a.1 + dy * t1)))
}

/// The nearest street with a name, not farther than `metres`.
pub fn nearest(lon: f64, lat: f64, metres: f64) -> Option<String> {
    let (px, py) = project(lon, lat);
    let k = lat.to_radians().cos().max(0.01);
    // Metres per unit of the map plane here.
    let m = 111_320.0 * k;
    let r = metres / m;
    let mut best: Option<(f64, String)> = None;
    for s in all().iter().filter(|s| s.covers(lon, lat)) {
        for q in s.seen(1, [px - r, py - r, px + r, py + r]) {
            for p in q.lines.iter().filter(|p| p.name > 0 && p.class >= Service) {
                for l in p.line.windows(2) {
                    let at = |p: Point| project(f64::from(p.0) / Q, f64::from(p.1) / Q);
                    let (a, b) = (at(l[0]), at(l[1]));
                    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
                    let n = dx * dx + dy * dy;
                    let t = if n > 0.0 { (((px - a.0) * dx + (py - a.1) * dy) / n).clamp(0.0, 1.0) } else { 0.0 };
                    let d = (a.0 + t * dx - px).hypot(a.1 + t * dy - py) * m;
                    if d <= metres && best.as_ref().is_none_or(|x| d < x.0) {
                        best = q.names.get(p.name as usize - 1).map(|n| (d, n.clone())).or(best);
                    }
                }
            }
        }
    }
    best.map(|b| b.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(out: &mut Vec<u8>, n: u64, b: &[u8]) {
        put(out, n << 3 | 2);
        put(out, b.len() as u64);
        out.extend(b);
    }
    fn number(out: &mut Vec<u8>, n: u64, v: u64) {
        put(out, n << 3);
        put(out, v);
    }
    fn deltas(v: &[i64]) -> Vec<u8> {
        let (mut out, mut last) = (Vec::new(), 0);
        for x in v {
            put_signed(&mut out, x - last);
            last = *x;
        }
        out
    }
    fn plain(v: &[u64]) -> Vec<u8> {
        let mut out = Vec::new();
        v.iter().for_each(|x| put(&mut out, *x));
        out
    }
    fn file_block(out: &mut Vec<u8>, kind: &str, data: &[u8]) {
        let mut blob = Vec::new();
        number(&mut blob, 2, data.len() as u64);
        field(&mut blob, 3, &pack(data).unwrap());
        let mut head = Vec::new();
        field(&mut head, 1, kind.as_bytes());
        number(&mut head, 3, blob.len() as u64);
        out.extend((head.len() as u32).to_be_bytes());
        out.extend(head);
        out.extend(blob);
    }

    /// A small town at 10° east, 50° north: a named street going east, a coast going north (land in the west), and a
    /// lake of two lines with an island.
    fn town() -> Vec<u8> {
        let words: [&str; 9] =
            ["", "highway", "residential", "name", "Mill Lane", "natural", "coastline", "water", "type"];
        let nodes: [(i64, f64, f64); 12] = [
            (1, 10.0, 50.0),
            (2, 10.02, 50.0),
            (3, 10.05, 49.9),
            (4, 10.05, 50.1),
            (5, 9.96, 50.02),
            (6, 9.98, 50.02),
            (7, 9.98, 50.04),
            (8, 9.96, 50.04),
            (9, 9.968, 50.028),
            (10, 9.972, 50.028),
            (11, 9.972, 50.032),
            (12, 9.968, 50.032),
        ];
        let mut dense = Vec::new();
        field(&mut dense, 1, &deltas(&nodes.map(|n| n.0)));
        field(&mut dense, 8, &deltas(&nodes.map(|n| (n.2 * 1e7).round() as i64)));
        field(&mut dense, 9, &deltas(&nodes.map(|n| (n.1 * 1e7).round() as i64)));
        let mut first = Vec::new();
        field(&mut first, 2, &dense);
        type Way = (u64, &'static [u64], &'static [u64], &'static [i64]);
        let ways: [Way; 5] = [
            (20, &[1, 3], &[2, 4], &[1, 2]),
            (21, &[5], &[6], &[3, 4]),
            (22, &[], &[], &[5, 6, 7]),
            (23, &[], &[], &[5, 8, 7]),
            (24, &[], &[], &[9, 10, 11, 12, 9]),
        ];
        let mut second = Vec::new();
        for (id, k, v, refs) in ways {
            let mut w = Vec::new();
            number(&mut w, 1, id);
            field(&mut w, 2, &plain(k));
            field(&mut w, 3, &plain(v));
            field(&mut w, 8, &deltas(refs));
            field(&mut second, 3, &w);
        }
        let mut area = Vec::new();
        number(&mut area, 1, 30);
        field(&mut area, 2, &plain(&[5]));
        field(&mut area, 3, &plain(&[7]));
        field(&mut area, 9, &deltas(&[22, 23, 24]));
        field(&mut area, 10, &plain(&[1, 1, 1]));
        let mut third = Vec::new();
        field(&mut third, 4, &area);
        let mut out = Vec::new();
        file_block(&mut out, "OSMHeader", b"");
        for g in [first, second, third] {
            let mut table = Vec::new();
            words.iter().for_each(|w| field(&mut table, 1, w.as_bytes()));
            let mut b = Vec::new();
            field(&mut b, 1, &table);
            field(&mut b, 2, &g);
            file_block(&mut out, "OSMData", &b);
        }
        out
    }

    fn folder(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("cs-map-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn names_run_along_gentle_bends() {
        let bend: Vec<(f32, f32)> = (0..20).map(|i| (i as f32 * 10.0, (i as f32 * 0.1).powi(2))).collect();
        assert_eq!(straight(&bend).next(), Some((bend[0], bend[19])));
        // Not around a corner, and nothing for a lone point.
        let corner = [(0.0, 0.0), (50.0, 0.0), (50.0, 50.0)];
        assert_eq!(straight(&corner).collect::<Vec<_>>(), [(corner[0], corner[1]), (corner[1], corner[2])]);
        assert_eq!(straight(&corner[..1]).count(), 0);
    }

    #[test]
    fn a_small_town_is_drawn_and_named() {
        let d = folder("town");
        std::fs::write(d.join("in.osm.pbf"), town()).unwrap();
        let a =
            convert(&d.join("in.osm.pbf"), &d.join("Town.streets"), "Town", &|_| {}, &AtomicBool::new(false)).unwrap();
        assert_eq!((a.name.as_str(), a.streets), ("Town", 1));
        assert!(!d.join("Town.part").exists());
        assert!(load(&d).is_empty());
        assert_eq!(nearest(10.01, 50.0002, 100.0).as_deref(), Some("Mill Lane"));
        assert_eq!(nearest(10.01, 50.01, 100.0), None, "too far away");
        let v = View::at(10.01, 50.02, 0.0002);
        let v = v.kept(600.0, 400.0);
        let px = crate::world().render(&v, 600, 400, 1.0).unwrap();
        let colour = |lon, lat| {
            let (x, y) = v.pixel(lon, lat, 600.0, 400.0);
            let i = (y as usize * 600 + x as usize) * 4;
            [px[i], px[i + 1], px[i + 2]]
        };
        assert_eq!(colour(10.01, 50.0), Street.look().0, "the street");
        assert_eq!(colour(10.055, 50.02), SEA, "right of the coast line is the sea");
        assert_ne!(colour(10.045, 50.02), SEA, "left of it is land");
        assert_eq!(colour(9.975, 50.022), SEA, "the lake");
        assert_ne!(colour(9.97, 50.03), SEA, "the island in it");
        let near = View::at(10.01, 50.0, 0.00002).kept(600.0, 400.0);
        assert!(near.scale < crate::NEAREST, "closer than without streets");
        let l = labels(&near, 600.0, 400.0);
        assert!(l.len() == 1 && l[0].text == "Mill Lane" && l[0].angle.abs() < 0.01, "{l:?}");
        assert!(View::at(60.0, 60.0, 0.00002).kept(600.0, 400.0).scale >= crate::NEAREST);
        close();
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn damaged_maps_give_an_error() {
        let d = folder("damaged");
        let (from, to) = (d.join("in.osm.pbf"), d.join("x.streets"));
        let good = town();
        let go = AtomicBool::new(false);
        let mut x = 0x2545_f491_4f6c_dd1du64;
        for i in 0..400 {
            let mut b = good.clone();
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let at = x as usize % b.len();
            if i % 3 == 0 {
                b.truncate(at)
            } else {
                b[at] ^= 1 << (x >> 40 & 7)
            }
            std::fs::write(&from, b).unwrap();
            if convert(&from, &to, "x", &|_| {}, &go).is_ok() {
                Streets::open(&to).unwrap();
                std::fs::remove_file(&to).unwrap();
            }
            assert!(!to.with_extension("part").exists());
        }
        std::fs::write(&from, &good).unwrap();
        assert!(matches!(convert(&from, &to, "x", &|_| {}, &AtomicBool::new(true)), Err(Error::Stopped)));
        // The finished file, damaged.
        convert(&from, &to, "x", &|_| {}, &go).unwrap();
        let good = std::fs::read(&to).unwrap();
        for at in 0..good.len() {
            let mut b = good.clone();
            b[at] ^= 0x55;
            std::fs::write(&to, b).unwrap();
            if let Ok(s) = Streets::open(&to) {
                s.seen(1, [9.9, -60.0, 10.1, -57.0]);
            }
        }
        std::fs::remove_dir_all(&d).unwrap();
    }
}
