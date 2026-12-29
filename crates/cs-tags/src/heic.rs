//! HEIC, HEIF and AVIF photos: boxes in boxes. A list says where each part of the photo is in the file. Changed
//! information goes into a box of its own at the end; when the list grows, all places in it are moved along.

use crate::{Edit, Error, Info, New, be16, be32, info, new_exif, new_xmp};
use std::ops::Range;

const BAD: Error = Error::Damaged("the photo file is damaged");
const ODD: Error = Error::Unsupported("the photo is built in an unusual way");
const RDF: &[u8] = b"application/rdf+xml";

pub fn is(b: &[u8]) -> bool {
    const BRANDS: [&[u8]; 9] = [b"heic", b"heix", b"heim", b"heis", b"hevc", b"hevx", b"mif1", b"msf1", b"avif"];
    b.get(4..8) == Some(b"ftyp") && b.get(8..12).is_some_and(|m| BRANDS.contains(&m))
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Part {
    pub name: [u8; 4],
    pub all: Range<usize>,
    /// Where its content begins.
    pub inside: usize,
}
impl Part {
    pub fn data<'a>(&self, b: &'a [u8]) -> &'a [u8] {
        &b[self.inside..self.all.end]
    }
}

/// The boxes in this part of the file.
pub(crate) fn boxes(b: &[u8], r: Range<usize>) -> Result<Vec<Part>, Error> {
    let mut v = Vec::new();
    let mut at = r.start;
    while at < r.end {
        let name = b.get(at + 4..at + 8).and_then(|n| n.try_into().ok()).ok_or(BAD)?;
        let (inside, len) = match be32(b, at).ok_or(BAD)? {
            0 => return Err(Error::Unsupported("the last part of the file has no size")),
            1 => {
                let n = b.get(at + 8..at + 16).and_then(|n| n.try_into().ok()).map(u64::from_be_bytes).ok_or(BAD)?;
                (at + 16, usize::try_from(n).map_err(|_| BAD)?)
            }
            n => (at + 8, n),
        };
        let end = at.checked_add(len).filter(|e| *e <= r.end && *e >= inside).ok_or(BAD)?;
        v.push(Part { name, all: at..end, inside });
        at = end;
    }
    Ok(v)
}

pub(crate) fn make(name: &[u8; 4], parts: &[&[u8]]) -> Result<Vec<u8>, Error> {
    let len = 8 + parts.iter().map(|p| p.len()).sum::<usize>();
    let mut v = u32::try_from(len).map_err(|_| Error::TooBig)?.to_be_bytes().to_vec();
    v.extend(name);
    parts.iter().for_each(|p| v.extend_from_slice(p));
    Ok(v)
}

/// Reads numbers one after the other.
struct Reader<'a>(&'a [u8]);
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        let (a, b) = self.0.split_at_checked(n).ok_or(BAD)?;
        self.0 = b;
        Ok(a)
    }
    fn num(&mut self, n: usize) -> Result<u64, Error> {
        Ok(self.take(n)?.iter().fold(0, |a, b| a << 8 | u64::from(*b)))
    }
}
fn put(o: &mut Vec<u8>, n: usize, v: u64) -> Result<(), Error> {
    if n < 8 && v >> (8 * n) != 0 {
        return Err(ODD);
    }
    o.extend(&v.to_be_bytes()[8 - n..]);
    Ok(())
}

/// Where the data of one item is.
#[derive(Clone, Debug, PartialEq)]
struct Place {
    id: u64,
    method: u64,
    outside: u64,
    base: u64,
    /// Number, place, length.
    pieces: Vec<[u64; 3]>,
}

#[derive(Clone, Debug)]
struct Places {
    version: u8,
    /// Sizes of: place, length, base, number.
    sizes: [usize; 4],
    items: Vec<Place>,
}

impl Places {
    fn read(d: &[u8]) -> Result<Self, Error> {
        let mut r = Reader(d);
        let version = r.num(1)? as u8;
        r.take(3)?;
        let s = r.num(2)? as usize;
        let sizes = [s >> 12, s >> 8 & 15, s >> 4 & 15, if version > 0 { s & 15 } else { 0 }];
        if version > 2 || sizes.iter().any(|s| ![0, 4, 8].contains(s)) {
            return Err(ODD);
        }
        let wide = if version == 2 { 4 } else { 2 };
        let mut items = Vec::new();
        for _ in 0..r.num(wide)? {
            let id = r.num(wide)?;
            let method = if version > 0 { r.num(2)? & 15 } else { 0 };
            let (outside, base) = (r.num(2)?, r.num(sizes[2])?);
            let mut pieces = Vec::new();
            for _ in 0..r.num(2)? {
                pieces.push([r.num(sizes[3])?, r.num(sizes[0])?, r.num(sizes[1])?]);
            }
            items.push(Place { id, method, outside, base, pieces });
        }
        Ok(Self { version, sizes, items })
    }

    fn write(&self) -> Result<Vec<u8>, Error> {
        let mut o = vec![self.version, 0, 0, 0];
        let [a, b, c, d] = self.sizes;
        put(&mut o, 2, (a << 12 | b << 8 | c << 4 | d) as u64)?;
        let wide = if self.version == 2 { 4 } else { 2 };
        put(&mut o, wide, self.items.len() as u64)?;
        for i in &self.items {
            put(&mut o, wide, i.id)?;
            if self.version > 0 {
                put(&mut o, 2, i.method)?;
            }
            put(&mut o, 2, i.outside)?;
            put(&mut o, c, i.base)?;
            put(&mut o, 2, i.pieces.len() as u64)?;
            for p in &i.pieces {
                put(&mut o, d, p[0])?;
                put(&mut o, a, p[1])?;
                put(&mut o, b, p[2])?;
            }
        }
        make(b"iloc", &[&o])
    }
}

/// An item: its number and where it is.
type Item = (u64, Vec<Range<usize>>);

struct Entry<'a> {
    id: u64,
    kind: [u8; 4],
    xmp: bool,
    locked: bool,
    raw: &'a [u8],
}

struct Photo<'a> {
    b: &'a [u8],
    top: Vec<Part>,
    meta: Part,
    parts: Vec<Part>,
    entries: Vec<Entry<'a>>,
    places: Places,
}

fn parse(b: &[u8]) -> Result<Photo<'_>, Error> {
    let top = boxes(b, 0..b.len())?;
    if top.iter().any(|p| matches!(&p.name, b"moov" | b"moof")) {
        return Err(Error::Unsupported("the photo is a row of moving pictures"));
    }
    let one = |v: &[Part], n: &[u8; 4]| {
        let mut all = v.iter().filter(|p| &p.name == n);
        let p = all.next().cloned();
        if all.next().is_some() { Err(ODD) } else { Ok(p) }
    };
    let meta = one(&top, b"meta")?.ok_or(BAD)?;
    if meta.all.len() < 12 {
        return Err(BAD);
    }
    let parts = boxes(b, meta.inside + 4..meta.all.end)?;
    for n in [b"iref", b"idat", b"pitm", b"iprp"] {
        one(&parts, n)?;
    }
    let places = Places::read(one(&parts, b"iloc")?.ok_or(BAD)?.data(b))?;
    let list = one(&parts, b"iinf")?.ok_or(BAD)?;
    let wide = if b.get(list.inside) == Some(&0) { 2 } else { 4 };
    let mut entries = Vec::new();
    if list.all.len() < 12 + wide {
        return Err(BAD);
    }
    for p in boxes(b, list.inside + 4 + wide..list.all.end)? {
        let mut r = Reader(p.data(b));
        let v = r.num(1)?;
        r.take(3)?;
        if &p.name != b"infe" || !(2..=3).contains(&v) {
            return Err(ODD);
        }
        let id = r.num(if v == 2 { 2 } else { 4 })?;
        let locked = r.num(2)? != 0;
        let kind: [u8; 4] = r.take(4)?.try_into().map_err(|_| BAD)?;
        // The name, then the kind of text.
        let xmp = &kind == b"mime" && r.0.split(|c| *c == 0).nth(1) == Some(RDF);
        entries.push(Entry { id, kind, xmp, locked, raw: &b[p.all.clone()] });
    }
    Ok(Photo { b, top, meta, parts, entries, places })
}

impl Photo<'_> {
    fn part(&self, n: &[u8; 4]) -> Option<&Part> {
        self.parts.iter().find(|p| &p.name == n)
    }

    /// Where in the file an item is.
    fn ranges(&self, i: &Place) -> Result<Vec<Range<usize>>, Error> {
        let (zero, end) = match i.method {
            0 => (0, self.b.len()),
            1 => self.part(b"idat").map(|p| (p.inside, p.all.end)).ok_or(BAD)?,
            _ => return Err(ODD),
        };
        if i.outside != 0 {
            return Err(ODD);
        }
        let one = |p: &[u64; 3]| {
            let at = i.base.checked_add(p[1]).and_then(|a| usize::try_from(a).ok())?.checked_add(zero)?;
            let to = at.checked_add(usize::try_from(p[2]).ok()?)?;
            // No length: all of it. No camera does that for more than one part.
            (p[2] > 0 && to <= end).then_some(at..to)
        };
        i.pieces.iter().map(|p| one(p).ok_or(ODD)).collect()
    }

    /// The one item of this kind: its number and where it is.
    fn find(&self, want: impl Fn(&Entry) -> bool) -> Result<Option<Item>, Error> {
        let mut all = self.entries.iter().filter(|e| want(e));
        let Some(e) = all.next() else { return Ok(None) };
        let mut at = self.places.items.iter().filter(|p| p.id == e.id);
        let p = at.next().ok_or(BAD)?;
        if all.next().is_some() || at.next().is_some() || e.locked {
            return Err(Error::Unsupported("the information in the photo is split into several parts"));
        }
        Ok(Some((e.id, self.ranges(p)?)))
    }
    fn exif(&self) -> Result<Option<Item>, Error> {
        self.find(|e| &e.kind == b"Exif")
    }
    fn xmp(&self) -> Result<Option<Item>, Error> {
        self.find(|e| e.xmp)
    }
    fn bytes(&self, r: &[Range<usize>]) -> Vec<u8> {
        r.iter().flat_map(|r| &self.b[r.clone()]).copied().collect()
    }

    /// The size of the main picture.
    fn size(&self) -> Option<(u32, u32)> {
        let main = self.main()?;
        let p = self.part(b"iprp")?;
        let v = boxes(self.b, p.inside..p.all.end).ok()?;
        let list = v.iter().find(|p| &p.name == b"ipco")?;
        let props = boxes(self.b, list.inside..list.all.end).ok()?;
        for m in v.iter().filter(|p| &p.name == b"ipma") {
            let mut r = Reader(m.data(self.b));
            let version = r.num(1).ok()?;
            let wide = r.num(3).ok()? & 1 == 1;
            for _ in 0..r.num(4).ok()? {
                let id = r.num(if version == 0 { 2 } else { 4 }).ok()?;
                for _ in 0..r.num(1).ok()? {
                    let n = if wide { r.num(2).ok()? & 0x7FFF } else { r.num(1).ok()? & 0x7F } as usize;
                    let Some(p) = n.checked_sub(1).and_then(|n| props.get(n)) else { continue };
                    if id == main && &p.name == b"ispe" {
                        let d = p.data(self.b);
                        return Some((be32(d, 4)? as u32, be32(d, 8)? as u32));
                    }
                }
            }
        }
        None
    }
    fn main(&self) -> Option<u64> {
        let d = self.part(b"pitm")?.data(self.b);
        if d.first() == Some(&0) { be16(d, 4) } else { be32(d, 4) }.map(|n| n as u64)
    }
}

/// How many bytes are in front of the EXIF block of an item.
fn front(d: &[u8]) -> Result<usize, Error> {
    be32(d, 0).and_then(|n| n.checked_add(4)).filter(|n| *n < d.len()).ok_or(BAD)
}

pub fn read(b: &[u8]) -> Result<Info, Error> {
    let p = parse(b)?;
    let get = |r: Option<Item>| r.map(|r| p.bytes(&r.1));
    let exif = get(p.exif()?);
    let at = exif.as_deref().map(front).transpose()?.unwrap_or(0);
    let xmp = get(p.xmp()?);
    Ok(info(exif.as_deref().map(|e| &e[at..]), xmp.as_deref(), p.size().unwrap_or_default()))
}

/// What happens to one of the two items.
struct Change {
    old: Option<Item>,
    /// `None`: the item goes.
    new: Option<Vec<u8>>,
    changed: bool,
    entry: Vec<u8>,
}

pub fn apply(b: &[u8], e: &Edit) -> Result<Option<Vec<u8>>, Error> {
    if e.strip || e.comment.is_some() {
        return Err(Error::Unsupported("this change is not possible in a HEIC photo"));
    }
    let p = parse(b)?;
    let (oe, ox) = (p.exif()?, p.xmp()?);
    let (be, bx) = (oe.as_ref().map(|r| p.bytes(&r.1)), ox.as_ref().map(|r| p.bytes(&r.1)));
    let at = be.as_deref().map(front).transpose()?.unwrap_or(0);
    let ne = match new_exif(be.as_deref().map(|d| &d[at..]), e)? {
        New::Set(n) => New::Set([be.as_deref().map_or(&[0; 4][..], |d| &d[..at]), &n].concat()),
        o => o,
    };
    let nx = new_xmp(bx.as_deref(), e)?;
    if ne == New::Keep && nx == New::Keep {
        return Ok(None);
    }
    let change = |old, bytes: Option<Vec<u8>>, n: New, entry: Vec<u8>| {
        let changed = n != New::Keep;
        let new = match n {
            New::Keep => bytes,
            New::Drop => None,
            New::Set(d) => Some(d),
        };
        Change { old, new, changed, entry }
    };
    let xmp_entry = [&b"mime\0"[..], RDF, b"\0"].concat();
    let mut both = [change(oe, be, ne, b"Exif\0".to_vec()), change(ox, bx, nx, xmp_entry)];

    // A box at the end that holds nothing but our information from last time is written anew.
    let last = p.top.last().filter(|t| &t.name == b"mdat" && t.all.start >= p.meta.all.end).cloned();
    let ours = last.filter(|t| {
        let inside = |r: &&Range<usize>| r.start >= t.inside && r.end <= t.all.end;
        let r = || both.iter().filter_map(|c| c.old.as_ref()).flat_map(|o| &o.1).filter(inside);
        let others = p.places.items.iter().filter(|i| both.iter().all(|c| c.old.as_ref().is_none_or(|o| o.0 != i.id)));
        let free = others
            .map(|i| p.ranges(i))
            .all(|r| r.is_ok_and(|r| r.iter().all(|r| r.end <= t.all.start || r.start >= t.all.end)));
        free && r().count() > 0 && r().map(|r| r.len()).sum::<usize>() == t.all.end - t.inside
    });
    let end = ours.as_ref().map_or(b.len(), |t| t.all.start);
    for c in &mut both {
        c.changed |= c.old.as_ref().is_some_and(|o| o.1.iter().any(|r| r.start >= end));
    }

    let mut places = p.places.clone();
    let mut entries: Vec<(u64, Vec<u8>)> = p.entries.iter().map(|e| (e.id, e.raw.to_vec())).collect();
    let mut tail = Vec::new();
    let (mut added, mut gone, mut fresh) = (Vec::new(), Vec::new(), Vec::new());
    let mut next = entries.iter().map(|e| e.0).chain(places.items.iter().map(|i| i.id)).max().unwrap_or(0) + 1;
    for c in both.iter().filter(|c| c.changed) {
        let id = c.old.as_ref().map(|o| o.0);
        let Some(new) = &c.new else {
            places.items.retain(|i| Some(i.id) != id);
            entries.retain(|e| Some(e.0) != id);
            gone.extend(id);
            continue;
        };
        let id = id.unwrap_or_else(|| {
            next += 1;
            added.push(next - 1);
            next - 1
        });
        if added.last() == Some(&id) {
            // The entry in the list: version 2, number, not protected, kind, no name (and the kind of text).
            let mut d = vec![2, 0, 0, 0];
            put(&mut d, 2, id)?;
            d.extend([0, 0]);
            d.extend(&c.entry);
            entries.push((id, make(b"infe", &[&d])?));
            places.items.push(Place { id, method: 0, outside: 0, base: 0, pieces: vec![] });
        }
        fresh.push((id, tail.len(), new.len()));
        tail.extend_from_slice(new);
    }

    // The new list has its final length whatever the places are: first the length, then the places.
    let build = |places: &Places| -> Result<Vec<u8>, Error> {
        let mut o = b[p.meta.inside..p.meta.inside + 4].to_vec();
        let mut linked = added.is_empty();
        for part in &p.parts {
            match &part.name {
                b"iloc" => o.extend(places.write()?),
                b"iinf" => {
                    let head = &b[part.inside..part.inside + 4];
                    let mut n = Vec::new();
                    put(&mut n, if head[0] == 0 { 2 } else { 4 }, entries.len() as u64)?;
                    let all: Vec<u8> = entries.iter().flat_map(|e| &e.1).copied().collect();
                    o.extend(make(b"iinf", &[head, &n, &all])?);
                }
                b"iref" => {
                    o.extend(links(&p, Some(part), &added, &gone)?);
                    linked = true;
                }
                _ => o.extend_from_slice(&b[part.all.clone()]),
            }
        }
        if !linked {
            o.extend(links(&p, None, &added, &gone)?);
        }
        make(b"meta", &[&o])
    };
    for (id, ..) in &fresh {
        let i = places.items.iter_mut().find(|i| i.id == *id).ok_or(BAD)?;
        *i = Place { id: *id, method: 0, outside: 0, base: 0, pieces: vec![[0, 0, 0]] };
    }
    let grown = build(&places)?.len() as i64 - p.meta.all.len() as i64;
    let moved = |v: u64| v.checked_add_signed(grown).ok_or(BAD);
    let behind = p.meta.all.end as u64;
    for i in places.items.iter_mut().filter(|i| i.method == 0 && fresh.iter().all(|f| f.0 != i.id)) {
        if i.base >= behind {
            i.base = moved(i.base)?;
        } else {
            for x in &mut i.pieces {
                if i.base + x[1] >= behind {
                    x[1] = moved(x[1])?;
                }
            }
        }
    }
    let new_end = moved(end as u64)?;
    for (id, at, len) in &fresh {
        let i = places.items.iter_mut().find(|i| i.id == *id).ok_or(BAD)?;
        let at = new_end + 8 + *at as u64;
        let (base, at) = match places.sizes {
            [4 | 8, 4 | 8, ..] => (0, at),
            [0, 4 | 8, 4 | 8, _] => (at, 0),
            _ => return Err(ODD),
        };
        i.base = base;
        i.pieces = vec![[0, at, *len as u64]];
    }

    // Old information is overwritten, so it is really gone.
    let mut old = b[..end].to_vec();
    for r in both.iter().filter(|c| c.changed).filter_map(|c| c.old.as_ref()).flat_map(|o| &o.1) {
        let shared = p.places.items.iter().filter(|i| both.iter().all(|c| c.old.as_ref().is_none_or(|o| o.0 != i.id)));
        for i in shared {
            if p.ranges(i)?.iter().any(|x| x.start < r.end && r.start < x.end) {
                return Err(ODD);
            }
        }
        if r.end <= end {
            old[r.clone()].fill(0);
        }
    }
    let mut meta = build(&places)?;
    if let Some(d) = p.part(b"idat") {
        // Its content was copied as it is; take the one with the overwritten parts.
        let new = boxes(&meta, 12..meta.len())?.into_iter().find(|x| x.name == *b"idat").ok_or(BAD)?;
        meta[new.all].copy_from_slice(&old[d.all.clone()]);
    }
    let mut out = old[..p.meta.all.start].to_vec();
    out.extend(&meta);
    out.extend(&old[p.meta.all.end..]);
    if !tail.is_empty() {
        out.extend(make(b"mdat", &[&tail])?);
    }
    Ok(Some(out))
}

/// The box that says what belongs together: the information describes the main picture.
fn links(p: &Photo, old: Option<&Part>, added: &[u64], gone: &[u64]) -> Result<Vec<u8>, Error> {
    let head = old.map_or(&[0; 4][..], |o| &p.b[o.inside..o.inside + 4]);
    let wide = if head.first() == Some(&0) { 2 } else { 4 };
    let mut o = head.to_vec();
    if let Some(l) = old {
        for part in boxes(p.b, l.inside + 4..l.all.end)? {
            let from = Reader(part.data(p.b)).num(wide)?;
            if !gone.contains(&from) {
                o.extend_from_slice(&p.b[part.all]);
            }
        }
    }
    for id in added {
        let mut d = Vec::new();
        put(&mut d, wide, *id)?;
        put(&mut d, 2, 1)?;
        put(&mut d, wide, p.main().ok_or(ODD)?)?;
        o.extend(make(b"cdsc", &[&d])?);
    }
    make(b"iref", &[&o])
}

/// Every item but the information, and everything that describes the pictures, is the same.
pub fn same_picture(a: &[u8], b: &[u8]) -> bool {
    let (Ok(x), Ok(y)) = (parse(a), parse(b)) else { return false };
    type Whole = (u64, [u8; 4], Vec<u8>);
    let items = |p: &Photo| -> Option<Vec<Whole>> {
        let pictures = p.entries.iter().filter(|e| &e.kind != b"Exif" && !e.xmp);
        pictures
            .map(|e| {
                let mut at = p.places.items.iter().filter(|i| i.id == e.id);
                // Some items have no data of their own.
                let d = at.next().map_or(Some(Vec::new()), |i| Some(p.bytes(&p.ranges(i).ok()?)))?;
                at.next().is_none().then_some((e.id, e.kind, d))
            })
            .collect()
    };
    let rest = |p: &Photo| -> Vec<Vec<u8>> {
        let same = |n: &[u8; 4]| !matches!(n, b"iloc" | b"iinf" | b"iref" | b"idat");
        p.parts.iter().filter(|x| same(&x.name)).map(|x| p.b[x.all.clone()].to_vec()).collect()
    };
    let i = items(&x);
    i.is_some() && i == items(&y) && rest(&x) == rest(&y)
}
