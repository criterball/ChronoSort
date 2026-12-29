//! MP4 and MOV videos: the place where they were taken, and the XMP block. A video is big, so it is not read as a
//! whole: the result is a list of pieces, most of them "copy this part of the old file". The list of where each piece
//! of picture and sound is gets corrected when they move, and all of it is checked again before anything is written.

use crate::heic::{Part, boxes, make};
use crate::{Edit, Error, New, be32, new_xmp};
use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;

const BAD: Error = Error::Damaged("the video file is damaged");
const ODD: Error = Error::Unsupported("the video is built in an unusual way");
/// The tables of hours of video are a few MB.
const MOST: u64 = 256 << 20;
const XMP_ID: [u8; 16] =
    [0xBE, 0x7A, 0xCF, 0xCB, 0x97, 0xA9, 0x42, 0xE8, 0x9C, 0x71, 0x99, 0x94, 0x91, 0xE3, 0xAF, 0xAC];
const PLACE: &[u8] = b"com.apple.quicktime.location.ISO6709";
const XYZ: &[u8; 4] = b"\xA9xyz";

/// By the first bytes of the file.
pub fn is(b: &[u8]) -> bool {
    const OTHER: [&[u8]; 3] = [b"crx ", b"jpx ", b"jp2 "];
    b.get(4..8) == Some(b"ftyp") && !crate::heic::is(b) && b.get(8..12).is_some_and(|m| !OTHER.contains(&m))
}

#[derive(Clone, Debug, PartialEq)]
pub enum Piece {
    /// This part of the old file.
    Copy(Range<u64>),
    New(Vec<u8>),
}
impl Piece {
    fn len(&self) -> u64 {
        match self {
            Piece::Copy(r) => r.end - r.start,
            Piece::New(b) => b.len() as u64,
        }
    }
}

struct Top {
    name: [u8; 4],
    all: Range<u64>,
}

/// The outermost boxes of the file.
fn top<R: Read + Seek>(f: &mut R) -> std::io::Result<Result<Vec<Top>, Error>> {
    let end = f.seek(SeekFrom::End(0))?;
    let (mut v, mut at) = (Vec::new(), 0u64);
    while at < end {
        let mut h = [0; 16];
        let n = (end - at).min(16) as usize;
        f.seek(SeekFrom::Start(at))?;
        f.read_exact(&mut h[..n])?;
        let small = u64::from(u32::from_be_bytes([h[0], h[1], h[2], h[3]]));
        let len = match small {
            0 => return Ok(Err(Error::Unsupported("the last part of the file has no size"))),
            1 => u64::from_be_bytes([h[8], h[9], h[10], h[11], h[12], h[13], h[14], h[15]]),
            s => s,
        };
        let least = if small == 1 { 16 } else { 8 };
        let Some(to) = at.checked_add(len).filter(|e| len >= least && *e <= end) else { return Ok(Err(BAD)) };
        v.push(Top { name: [h[4], h[5], h[6], h[7]], all: at..to });
        if v.len() > 10_000 {
            return Ok(Err(ODD));
        }
        at = to;
    }
    Ok(Ok(v))
}

fn load<R: Read + Seek>(f: &mut R, r: &Range<u64>) -> std::io::Result<Vec<u8>> {
    let mut b = vec![0; (r.end - r.start) as usize];
    f.seek(SeekFrom::Start(r.start))?;
    f.read_exact(&mut b)?;
    Ok(b)
}

/// The changed video; `None` when it is like this already.
pub fn apply<R: Read + Seek>(f: &mut R, e: &Edit) -> std::io::Result<Result<Option<Vec<Piece>>, Error>> {
    if e.strip || e.comment.is_some() || !e.regions.is_empty() || e.exif.values().any(Option::is_some) {
        return Ok(Err(Error::Unsupported("this change is not possible in a video")));
    }
    let tops = match top(f)? {
        Ok(t) => t,
        Err(e) => return Ok(Err(e)),
    };
    let has = |n: &[u8; 4]| tops.iter().filter(|t| &t.name == n).count();
    if has(b"moov") != 1 || [b"moof", b"sidx", b"mfra", b"meta", b"ssix"].iter().any(|n| has(n) > 0) {
        return Ok(Err(ODD));
    }
    let (mut moov, mut xmp, mut kind) = (Vec::new(), None, [0; 4]);
    for (i, t) in tops.iter().enumerate() {
        match &t.name {
            b"ftyp" | b"moov" | b"uuid" if t.all.end - t.all.start > MOST => return Ok(Err(ODD)),
            b"ftyp" => kind.copy_from_slice(&load(f, &(t.all.start + 8..t.all.start + 12))?),
            b"moov" => moov = load(f, &t.all)?,
            b"uuid" if t.all.end - t.all.start >= 24 => {
                let d = load(f, &t.all)?;
                if d[8..24] == XMP_ID && xmp.replace((i, d[24..].to_vec())).is_some() {
                    return Ok(Err(ODD));
                }
            }
            _ => {}
        }
    }
    Ok(plan(&tops, &moov, xmp, &kind == b"qt  ", e))
}

fn plan(
    tops: &[Top],
    moov: &[u8],
    outer: Option<(usize, Vec<u8>)>,
    quicktime: bool,
    e: &Edit,
) -> Result<Option<Vec<Piece>>, Error> {
    if be32(moov, 0) == Some(1) {
        return Err(ODD);
    }
    let parts = boxes(moov, 8..moov.len())?;
    let one = |n: &[u8; 4]| {
        let mut all = parts.iter().filter(|p| &p.name == n);
        let p = all.next();
        if all.next().is_some() { Err(ODD) } else { Ok(p) }
    };
    if one(b"cmov")?.is_some() || one(b"mvex")?.is_some() {
        return Err(ODD);
    }
    // What the user has stored: a row of boxes, sometimes with four zeros at the end.
    let udta = one(b"udta")?;
    let (mut own, mut zeros) = (Vec::new(), &[][..]);
    if let Some(u) = udta {
        let mut end = u.all.end;
        if u.data(moov).len() % 4 == 0 && u.data(moov).ends_with(&[0; 4]) && boxes(moov, u.inside..end).is_err() {
            end -= 4;
            zeros = &[0; 4];
        }
        own = boxes(moov, u.inside..end)?;
    }
    let named = |n: &[u8; 4]| own.iter().filter(|p| &p.name == n).collect::<Vec<_>>();
    let inner = named(b"XMP_");
    if inner.len() > 1 || inner.len() == 1 && outer.is_some() {
        return Err(Error::Unsupported("the information in the video is split into several parts"));
    }
    let old = inner.first().map(|p| p.data(moov)).or(outer.as_ref().map(|o| &o.1[..]));
    let xmp = new_xmp(old, e)?;
    let place = e.video_place.map(|p| p.map(|(la, lo)| format!("{la:+08.4}{lo:+09.4}/")));
    let meta = one(b"meta")?;
    let list = match &place {
        Some(p) => keys(moov, meta, p.as_deref())?,
        None => New::Keep,
    };
    let xyz = match &place {
        None => New::Keep,
        Some(p) => {
            let new = p.as_ref().map(|p| {
                // Length, language (none), text.
                let d = [&(p.len() as u16).to_be_bytes()[..], &[0, 0], p.as_bytes()].concat();
                make(XYZ, &[&d])
            });
            let was: Vec<u8> = named(XYZ).iter().flat_map(|p| &moov[p.all.clone()]).copied().collect();
            New::from((!was.is_empty()).then_some(&was[..]), new.transpose()?)
        }
    };
    if (&xmp, &list, &xyz) == (&New::Keep, &New::Keep, &New::Keep) {
        return Ok(None);
    }
    let inside = !inner.is_empty() || outer.is_none() && quicktime;

    // The new list of everything, with the old places in it.
    let mut u = Vec::new();
    for p in &own {
        let gone = &p.name == XYZ && xyz != New::Keep || &p.name == b"XMP_" && xmp != New::Keep;
        if !gone {
            u.extend_from_slice(&moov[p.all.clone()]);
        }
    }
    if let New::Set(x) = &xyz {
        u.extend(x);
    }
    if let (New::Set(x), true) = (&xmp, inside) {
        u.extend(make(b"XMP_", &[x])?);
    }
    let u = if u.is_empty() { vec![] } else { make(b"udta", &[&u, zeros])? };
    let mut o = Vec::new();
    for p in &parts {
        match &p.name {
            b"udta" => o.extend(&u),
            b"meta" if list == New::Drop => {}
            b"meta" => match &list {
                New::Set(m) => o.extend(m),
                _ => o.extend_from_slice(&moov[p.all.clone()]),
            },
            _ => o.extend_from_slice(&moov[p.all.clone()]),
        }
    }
    if udta.is_none() {
        o.extend(&u);
    }
    if let (None, New::Set(m)) = (meta, &list) {
        o.extend(m);
    }
    let new = make(b"moov", &[&o])?;

    let packed = |x: &[u8]| make(b"uuid", &[&XMP_ID, x]);
    let mut out = Vec::new();
    let mut from = Vec::new();
    for (i, t) in tops.iter().enumerate() {
        let p = match (&t.name, &outer) {
            (b"moov", _) => Piece::New(new.clone()),
            (_, Some(x)) if x.0 == i => match &xmp {
                New::Keep => Piece::Copy(t.all.clone()),
                New::Drop => continue,
                New::Set(x) => Piece::New(packed(x)?),
            },
            _ => Piece::Copy(t.all.clone()),
        };
        from.push(i);
        out.push(p);
    }
    if let (New::Set(x), None, false) = (&xmp, &outer, inside) {
        out.push(Piece::New(packed(x)?));
    }
    // Where each old part is now.
    let mut at = 0u64;
    let mut moved: Vec<(Range<u64>, u64)> = Vec::new();
    let mut place_of_moov = 0;
    for (k, p) in out.iter().enumerate() {
        match p {
            Piece::Copy(r) => moved.push((r.clone(), at)),
            Piece::New(_) if from.get(k).is_some_and(|i| &tops[*i].name == b"moov") => place_of_moov = k,
            Piece::New(_) => {}
        }
        at += p.len();
    }
    let mut new = new;
    for table in tables(&new)? {
        table.each(&mut new, |old| {
            let (r, to) = moved.iter().find(|m| m.0.contains(&old)).ok_or(ODD)?;
            Ok(to + (old - r.start))
        })?;
    }
    check(moov, &new, &moved)?;
    out[place_of_moov] = Piece::New(new);
    Ok(Some(out))
}

/// A table with the places of picture or sound data.
struct Table {
    at: Range<usize>,
    wide: bool,
}
impl Table {
    fn each(&self, b: &mut [u8], mut f: impl FnMut(u64) -> Result<u64, Error>) -> Result<(), Error> {
        for c in b[self.at.clone()].chunks_exact_mut(if self.wide { 8 } else { 4 }) {
            let old = c.iter().fold(0u64, |a, x| a << 8 | u64::from(*x));
            let new = f(old)?.to_be_bytes();
            if self.wide {
                c.copy_from_slice(&new);
            } else if new[..4] == [0; 4] {
                c.copy_from_slice(&new[4..]);
            } else {
                return Err(Error::Unsupported("the video is too big for this change"));
            }
        }
        Ok(())
    }
}

fn tables(moov: &[u8]) -> Result<Vec<Table>, Error> {
    let mut v = Vec::new();
    let mut todo: Vec<Part> = boxes(moov, 8..moov.len())?.into_iter().filter(|p| &p.name == b"trak").collect();
    while let Some(p) = todo.pop() {
        match &p.name {
            b"trak" | b"mdia" | b"minf" | b"stbl" | b"dinf" => {
                let mut r = p.inside..p.all.end;
                // Old MOV files may end a row with four zeros.
                if boxes(moov, r.clone()).is_err() && moov[r.clone()].ends_with(&[0; 4]) {
                    r.end -= 4;
                }
                todo.extend(boxes(moov, r)?);
            }
            // Data in other files, and places we do not know how to correct.
            b"dref" => {
                for d in boxes(moov, p.inside + 8..p.all.end.max(p.inside + 8))? {
                    if d.data(moov).get(3).is_none_or(|f| f & 1 == 0) {
                        return Err(Error::Unsupported("the video uses other files"));
                    }
                }
            }
            b"saio" => return Err(ODD),
            n @ (b"stco" | b"co64") => {
                let wide = n == b"co64";
                let count = be32(moov, p.inside + 4).ok_or(BAD)?;
                let end = count.checked_mul(if wide { 8 } else { 4 }).and_then(|n| n.checked_add(p.inside + 8));
                let end = end.filter(|e| *e <= p.all.end).ok_or(BAD)?;
                v.push(Table { at: p.inside + 8..end, wide });
            }
            _ => {}
        }
    }
    v.sort_by_key(|t| t.at.start);
    Ok(v)
}

/// Every place in the new list must lead to the same bytes as before, and nothing else about the tracks may differ.
fn check(old: &[u8], new: &[u8], moved: &[(Range<u64>, u64)]) -> Result<(), Error> {
    const NO: Error = Error::Damaged("the video would not have stayed the same");
    let (mut a, mut b) = (old.to_vec(), new.to_vec());
    let (ta, tb) = (tables(old)?, tables(new)?);
    let (mut pa, mut pb) = (Vec::new(), Vec::new());
    for t in &ta {
        t.each(&mut a, |p| {
            pa.push(p);
            Ok(0)
        })?;
    }
    for t in &tb {
        t.each(&mut b, |p| {
            pb.push(p);
            Ok(0)
        })?;
    }
    let back =
        |p: u64| moved.iter().find(|m| (m.1..m.1 + (m.0.end - m.0.start)).contains(&p)).map(|m| m.0.start + p - m.1);
    let tracks = |b: &[u8]| -> Result<Vec<Vec<u8>>, Error> {
        let keep = |p: &Part| !matches!(&p.name, b"udta" | b"meta");
        Ok(boxes(b, 8..b.len())?.into_iter().filter(keep).map(|p| b[p.all].to_vec()).collect())
    };
    let same = pa.len() == pb.len() && pa.iter().zip(&pb).all(|(x, y)| back(*y) == Some(*x));
    if same && tracks(&a)? == tracks(&b)? { Ok(()) } else { Err(NO) }
}

/// The list of named values that phones use (`moov/meta`), with the place set or removed.
fn keys(moov: &[u8], meta: Option<&Part>, place: Option<&str>) -> Result<New, Error> {
    // Text, no language, and the value.
    let value = |p: &str| make(b"data", &[&[0, 0, 0, 1, 0, 0, 0, 0], p.as_bytes()]);
    let head = |n: usize| [&[0; 4][..], &(n as u32).to_be_bytes()].concat();
    let entry = || make(b"mdta", &[PLACE]);
    let Some(m) = meta else {
        let Some(p) = place else { return Ok(New::Keep) };
        let hdlr = make(b"hdlr", &[&[0; 8], b"mdta", &[0; 12]])?;
        let keys = make(b"keys", &[&head(1), &entry()?])?;
        let list = make(b"ilst", &[&make(&[0, 0, 0, 1], &[&value(p)?])?])?;
        return Ok(New::Set(make(b"meta", &[&hdlr, &keys, &list])?));
    };
    let old = &moov[m.all.clone()];
    let d = m.data(moov);
    let skip = if d.get(4..8) == Some(b"hdlr") { 0 } else { 4 };
    if m.all.len() < 8 + skip {
        return Err(BAD);
    }
    let parts = boxes(moov, m.inside + skip..m.all.end)?;
    let get = |n: &[u8; 4]| {
        let mut all = parts.iter().filter(|p| &p.name == n);
        let p = all.next();
        if all.next().is_some() { Err(ODD) } else { Ok(p) }
    };
    let (Some(h), Some(k), Some(l)) = (get(b"hdlr")?, get(b"keys")?, get(b"ilst")?) else { return Err(ODD) };
    if h.data(moov).get(8..12) != Some(b"mdta") || get(b"iloc")?.is_some() || k.data(moov).len() < 8 {
        return Err(ODD);
    }
    let names = boxes(moov, k.inside + 8..k.all.end)?;
    let mut mine = names.iter().enumerate().filter(|(_, p)| p.data(moov) == PLACE).map(|x| x.0 as u32 + 1);
    let number = mine.next();
    if mine.next().is_some() || be32(moov, k.inside + 4) != Some(names.len()) {
        return Err(ODD);
    }
    let mut values = Vec::new();
    let mut done = false;
    for v in boxes(moov, l.inside..l.all.end)? {
        let n = u32::from_be_bytes(v.name);
        match (number, place) {
            (Some(x), Some(p)) if n == x => {
                if !done {
                    values.extend(make(&v.name, &[&value(p)?])?);
                }
                done = true;
            }
            (Some(x), None) if n == x => {}
            // The names behind the removed one move up.
            (Some(x), None) if n > x => values.extend(make(&(n - 1).to_be_bytes(), &[v.data(moov)])?),
            _ => values.extend_from_slice(&moov[v.all.clone()]),
        }
    }
    let mut list: Vec<u8> = Vec::new();
    let mut count = 0;
    for (i, p) in names.iter().enumerate() {
        if place.is_some() || number != Some(i as u32 + 1) {
            list.extend_from_slice(&moov[p.all.clone()]);
            count += 1;
        }
    }
    if let (Some(p), false) = (place, done) {
        let n = number.unwrap_or_else(|| {
            count += 1;
            count
        });
        if number.is_none() {
            list.extend(entry()?);
        }
        values.extend(make(&n.to_be_bytes(), &[&value(p)?])?);
    }
    if count == 0 && parts.iter().all(|p| matches!(&p.name, b"hdlr" | b"keys" | b"ilst")) {
        return Ok(New::Drop);
    }
    let mut o = d[..skip].to_vec();
    for p in &parts {
        match &p.name {
            b"keys" => o.extend(make(b"keys", &[&head(count as usize), &list])?),
            b"ilst" => o.extend(make(b"ilst", &[&values])?),
            _ => o.extend_from_slice(&moov[p.all.clone()]),
        }
    }
    Ok(New::from(Some(old), Some(make(b"meta", &[&o])?)))
}

/// Write the pieces one after the other.
pub fn write<R: Read + Seek>(f: &mut R, plan: &[Piece], out: &mut impl std::io::Write) -> std::io::Result<()> {
    for p in plan {
        match p {
            Piece::New(b) => out.write_all(b)?,
            Piece::Copy(r) => {
                f.seek(SeekFrom::Start(r.start))?;
                let n = std::io::copy(&mut f.by_ref().take(r.end - r.start), out)?;
                if n != r.end - r.start {
                    return Err(std::io::ErrorKind::UnexpectedEof.into());
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// A tiny video: the list first or last, picture data "ABCDEFGH" in two pieces.
    fn video(brand: &[u8; 4], first: bool, extra: &[u8]) -> Vec<u8> {
        let b = |n: &[u8; 4], p: &[&[u8]]| make(n, p).unwrap();
        let ftyp = b(b"ftyp", &[brand, &[0; 4], brand]);
        let build = |at: u32| {
            let stco = b(b"stco", &[&[0; 4], &2u32.to_be_bytes(), &at.to_be_bytes(), &(at + 4).to_be_bytes()]);
            let dref = b(b"dref", &[&[0; 4], &1u32.to_be_bytes(), &b(b"url ", &[&[0, 0, 0, 1]])]);
            let stbl = b(b"stbl", &[&stco]);
            let minf = b(b"minf", &[&b(b"dinf", &[&dref]), &stbl]);
            b(b"moov", &[&b(b"mvhd", &[&[0; 100]]), &b(b"trak", &[&b(b"mdia", &[&minf])]), extra])
        };
        let mdat = b(b"mdat", &[b"ABCDEFGH"]);
        let size = build(0).len();
        if first {
            [&ftyp[..], &build((ftyp.len() + size + 8) as u32), &mdat].concat()
        } else {
            [&ftyp[..], &mdat, &build(ftyp.len() as u32 + 8)].concat()
        }
    }

    fn edit(a: &[&str]) -> Edit {
        Edit::from_args(&a.iter().map(ToString::to_string).collect::<Vec<_>>()).unwrap()
    }
    fn run(b: &[u8], e: &Edit) -> Result<Option<Vec<u8>>, Error> {
        let mut c = Cursor::new(b);
        Ok(apply(&mut c, e).unwrap()?.map(|p| {
            let mut o = Vec::new();
            write(&mut c, &p, &mut o).unwrap();
            o
        }))
    }
    /// The picture data, found with the list.
    fn picture(b: &[u8]) -> Vec<u8> {
        let t = boxes(b, 0..b.len()).unwrap();
        let mut m = b[t.iter().find(|p| &p.name == b"moov").unwrap().all.clone()].to_vec();
        let mut out = Vec::new();
        for t in tables(&m).unwrap() {
            t.each(&mut m, |p| {
                out.extend_from_slice(&b[p as usize..p as usize + 4]);
                Ok(0)
            })
            .unwrap();
        }
        out
    }
    fn has(b: &[u8], s: &str) -> bool {
        b.windows(s.len()).any(|w| w == s.as_bytes())
    }

    const HERE: [&str; 3] = [
        "-Keys:GPSCoordinates=-34.9205, 138.607",
        "-UserData:GPSCoordinates=-34.9205, 138.607",
        "-XMP-photoshop:City=Adelaide",
    ];
    const GONE: [&str; 3] = ["-Keys:GPSCoordinates=", "-UserData:GPSCoordinates=", "-XMP-photoshop:City="];

    #[test]
    fn a_place_goes_in_and_out_again() {
        for brand in [b"isom", b"qt  "] {
            for first in [true, false] {
                let v = video(brand, first, &[]);
                let n = run(&v, &edit(&HERE)).unwrap().unwrap();
                assert_eq!(picture(&n), b"ABCDEFGH");
                let twice = n
                    .windows(20)
                    .filter(|w| w == b"-34.9205+138.6070/\0\0" || w.ends_with(b"-34.9205+138.6070/"))
                    .count();
                assert!(twice >= 2 && has(&n, "Adelaide"), "{brand:?} {first}");
                assert_eq!(run(&n, &edit(&HERE)).unwrap(), None, "the same again changes nothing");
                let back = run(&n, &edit(&GONE)).unwrap().unwrap();
                assert_eq!(back, v, "removed again: like before");
            }
        }
    }

    #[test]
    fn other_values_stay() {
        // A list from a phone with the maker in front of and the model behind the place.
        let b = |n: &[u8; 4], p: &[&[u8]]| make(n, p).unwrap();
        let text = |t: &str| b(b"data", &[&[0, 0, 0, 1, 0, 0, 0, 0], t.as_bytes()]);
        let names = [b(b"mdta", &[b"com.x.make"]), b(b"mdta", &[PLACE]), b(b"mdta", &[b"com.x.model"])].concat();
        let vals = [
            b(&[0, 0, 0, 1], &[&text("Maker")]),
            b(&[0, 0, 0, 2], &[&text("+01.0000+002.0000/")]),
            b(&[0, 0, 0, 3], &[&text("Model")]),
        ]
        .concat();
        let hdlr = b(b"hdlr", &[&[0; 8], b"mdta", &[0; 12]]);
        let meta = b(b"meta", &[&hdlr, &b(b"keys", &[&[0, 0, 0, 0, 0, 0, 0, 3], &names]), &b(b"ilst", &[&vals])]);
        let v = video(b"qt  ", true, &meta);
        let n = run(&v, &edit(&GONE)).unwrap().unwrap();
        assert!(!has(&n, "+01.0000") && has(&n, "Maker") && has(&n, "Model") && picture(&n) == b"ABCDEFGH");
        let t = n.windows(4).position(|w| w == b"ilst").unwrap();
        let second = 4 + t + b(&[0, 0, 0, 1], &[&text("Maker")]).len();
        assert_eq!(n[second + 4..second + 8], [0, 0, 0, 2], "the model is number 2 now");
        let n = run(&v, &edit(&HERE)).unwrap().unwrap();
        assert!(!has(&n, "+01.0000") && has(&n, "-34.9205+138.6070/") && has(&n, "Model"));
    }

    #[test]
    fn unusual_and_damaged_videos_are_refused_or_stay_whole() {
        let v = video(b"isom", true, &[]);
        assert!(run(&v, &edit(&["-EXIF:Rating=4"])).is_err());
        let more = [&v[..], &make(b"moof", &[&[0; 8]]).unwrap()].concat();
        assert!(run(&more, &edit(&HERE)).is_err());
        let mut x = 0x2545_f491_4f6c_dd1du64;
        for i in 0..20_000 {
            let mut d = v.clone();
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let at = x as usize % d.len();
            if i % 5 == 0 {
                d.truncate(at)
            } else {
                d[at] = (x >> 32) as u8
            }
            let _ = run(&d, &edit(&HERE));
        }
    }
}
