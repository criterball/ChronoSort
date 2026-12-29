//! EXIF: a small TIFF structure inside the photo. Changes are made without moving anything that is there already,
//! because the camera's private data (MakerNote) refers to places in this block that nobody else knows about.
//! New data goes to the end; what was replaced or removed is overwritten with zeros, so it is really gone.

use crate::Error;
use std::collections::BTreeMap;
use std::ops::Range;

pub const EXIF_IFD: u16 = 0x8769;
pub const GPS_IFD: u16 = 0x8825;
const INTEROP_IFD: u16 = 0xA005;
const THUMB_AT: u16 = 0x0201;
const THUMB_LEN: u16 = 0x0202;
/// More entries than any real photo has.
const MAX_ENTRIES: usize = 2000;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Dir {
    Main,
    Exif,
    Gps,
    Interop,
    Thumb,
}

/// A value as it is stored: TIFF type, number of parts, bytes in the byte order of the block.
#[derive(Clone, PartialEq, Debug)]
pub enum Value {
    Text(String),
    Bytes(Vec<u8>),
    Undefined(Vec<u8>),
    Short(u16),
    Long(u32),
    Rationals(Vec<(u32, u32)>),
}

#[derive(Clone, Copy, Debug)]
struct Entry {
    tag: u16,
    kind: u16,
    count: u32,
    raw: [u8; 4],
}

fn size_of(kind: u16) -> Option<usize> {
    Some(match kind {
        1 | 2 | 6 | 7 | 129 => 1,
        3 | 8 => 2,
        4 | 9 | 11 | 13 => 4,
        5 | 10 | 12 => 8,
        _ => return None,
    })
}

pub struct Tiff {
    b: Vec<u8>,
    little: bool,
    dead: Vec<Range<usize>>,
    /// In a TIFF or RAW file: pictures and further tables, which are never touched.
    keep: Vec<Range<usize>>,
}

impl Tiff {
    /// An empty block.
    pub fn new() -> Self {
        Self { b: vec![b'I', b'I', 42, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0, 0], little: true, dead: vec![], keep: vec![] }
    }

    pub fn parse(b: &[u8]) -> Result<Self, Error> {
        let little = match b.get(..4) {
            Some([b'I', b'I', 42, 0]) => true,
            Some([b'M', b'M', 0, 42]) => false,
            _ => return Err(Error::Damaged("the EXIF block has no valid start")),
        };
        let t = Self { b: b.to_vec(), little, dead: vec![], keep: vec![] };
        t.entries(t.main()?)?;
        Ok(t)
    }

    /// A whole TIFF or RAW file.
    pub fn parse_file(b: &[u8]) -> Result<Self, Error> {
        let little = b.starts_with(b"II");
        let mut t = Self { b: b.to_vec(), little, dead: vec![], keep: vec![] };
        let main = t.main()?;
        t.keep = t.others(main)?;
        Ok(t)
    }

    pub fn kept(&self) -> &[Range<usize>] {
        &self.keep
    }

    /// Many numbers of one entry.
    fn numbers(&self, e: &Entry) -> Vec<usize> {
        let Some(len) = size_of(e.kind).and_then(|s| s.checked_mul(e.count as usize)) else { return vec![] };
        let b = if len <= 4 { Some(&e.raw[..len]) } else { self.outside(e).map(|r| &self.b[r]) };
        match (e.kind, b) {
            (3, Some(b)) => {
                let one = |c: &[u8; 2]| if self.little { u16::from_le_bytes(*c) } else { u16::from_be_bytes(*c) };
                b.as_chunks::<2>().0.iter().map(|c| usize::from(one(c))).collect()
            }
            (4 | 13, Some(b)) => b.as_chunks::<4>().0.iter().map(|c| self.long(c) as usize).collect(),
            _ => vec![],
        }
    }

    /// All pictures, and all tables but the ones that can be changed here, with everything they point at.
    fn others(&self, main: usize) -> Result<Vec<Range<usize>>, Error> {
        const ODD: Error = Error::Unsupported("the file has unusually many tables");
        const RAW: Error = Error::Unsupported("not everything in this file is known");
        let mut out = Vec::new();
        let mut todo = vec![main];
        let mut seen = Vec::new();
        while let Some(at) = todo.pop() {
            if seen.contains(&at) {
                continue;
            }
            seen.push(at);
            if seen.len() > 200 {
                return Err(ODD);
            }
            let (v, next) = match self.entries(at) {
                Ok(x) => x,
                Err(e) if at == main => return Err(e),
                Err(_) => return Err(RAW),
            };
            // Some cameras name their picture data like a table, and it goes on to the end of the file: hands off.
            let real = |e: &Entry| size_of(e.kind).is_some() || e.kind == 0;
            if v.is_empty() || !v.is_sorted_by_key(|e| e.tag) || !v.iter().all(real) {
                return Err(RAW);
            }
            if at != main {
                out.push(at..(at + 6 + v.len() * 12).min(self.b.len()));
                out.extend(v.iter().filter_map(|e| self.outside(e)));
            }
            let list = |tag| v.iter().find(|e| e.tag == tag).map(|e| self.numbers(e)).unwrap_or_default();
            for (a, n) in [(273, 279), (324, 325), (THUMB_AT, THUMB_LEN)] {
                for (a, n) in list(a).into_iter().zip(list(n)) {
                    out.push(a.min(self.b.len())..a.saturating_add(n).min(self.b.len()));
                }
            }
            let end = self.b.len();
            todo.extend(list(330).into_iter().chain([next as usize]).filter(|&x| x >= 8 && x < end));
        }
        out.retain(|r| !r.is_empty());
        out.sort_by_key(|r| (r.start, r.end));
        Ok(out)
    }

    fn u16(&self, at: usize) -> Option<u16> {
        let b = self.b.get(at..at.checked_add(2)?)?.try_into().ok()?;
        Some(if self.little { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) })
    }
    fn u32(&self, at: usize) -> Option<u32> {
        let b = self.b.get(at..at.checked_add(4)?)?.try_into().ok()?;
        Some(if self.little { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) })
    }
    fn p16(&self, v: u16) -> [u8; 2] {
        if self.little { v.to_le_bytes() } else { v.to_be_bytes() }
    }
    fn p32(&self, v: u32) -> [u8; 4] {
        if self.little { v.to_le_bytes() } else { v.to_be_bytes() }
    }
    fn number(&self, e: &Entry) -> Option<u32> {
        match (e.kind, e.count) {
            (3, 1) => {
                let b = [e.raw[0], e.raw[1]];
                Some(u32::from(if self.little { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) }))
            }
            (4 | 13, 1) => Some(if self.little { u32::from_le_bytes(e.raw) } else { u32::from_be_bytes(e.raw) }),
            _ => None,
        }
    }

    fn main(&self) -> Result<usize, Error> {
        self.u32(4).map(|x| x as usize).filter(|&x| x >= 8).ok_or(Error::Damaged("the EXIF block has no first table"))
    }

    /// The table at `at`: its entries and the place of the next table.
    fn entries(&self, at: usize) -> Result<(Vec<Entry>, u32), Error> {
        const BAD: Error = Error::Damaged("a table in the EXIF block is cut off");
        let n = usize::from(self.u16(at).ok_or(BAD)?);
        if n > MAX_ENTRIES || at + 2 + n * 12 > self.b.len() {
            return Err(BAD);
        }
        let mut v = Vec::with_capacity(n + 4);
        for i in 0..n {
            let p = at + 2 + i * 12;
            let raw = [self.b[p + 8], self.b[p + 9], self.b[p + 10], self.b[p + 11]];
            v.push(Entry {
                tag: self.u16(p).ok_or(BAD)?,
                kind: self.u16(p + 2).ok_or(BAD)?,
                count: self.u32(p + 4).ok_or(BAD)?,
                raw,
            });
        }
        // Some programs leave out the last four bytes when nothing follows.
        Ok((v, self.u32(at + 2 + n * 12).unwrap_or(0)))
    }

    /// Where a value is stored when it does not fit into its entry.
    fn outside(&self, e: &Entry) -> Option<Range<usize>> {
        let len = size_of(e.kind)?.checked_mul(e.count as usize)?;
        let at = if self.little { u32::from_le_bytes(e.raw) } else { u32::from_be_bytes(e.raw) } as usize;
        (len > 4 && at >= 8 && at.checked_add(len)? <= self.b.len()).then(|| at..at + len)
    }

    fn place(&self, d: Dir) -> Option<usize> {
        let main = self.main().ok()?;
        let link = |at: usize, tag: u16| {
            let e = self.entries(at).ok()?.0.into_iter().find(|e| e.tag == tag)?;
            self.number(&e).map(|x| x as usize).filter(|&x| x >= 8 && x < self.b.len())
        };
        match d {
            Dir::Main => Some(main),
            Dir::Exif => link(main, EXIF_IFD),
            Dir::Gps => link(main, GPS_IFD),
            Dir::Interop => link(link(main, EXIF_IFD)?, INTEROP_IFD),
            Dir::Thumb => self.entries(main).ok().map(|x| x.1 as usize).filter(|&x| x >= 8 && x < self.b.len()),
        }
    }

    /// The bytes of a value, and its type.
    pub fn get(&self, d: Dir, tag: u16) -> Option<(u16, Vec<u8>)> {
        let e = self.entries(self.place(d)?).ok()?.0.into_iter().find(|e| e.tag == tag)?;
        let len = size_of(e.kind)?.checked_mul(e.count as usize)?;
        Some((e.kind, if len <= 4 { e.raw[..len].to_vec() } else { self.b[self.outside(&e)?].to_vec() }))
    }

    pub fn text(&self, d: Dir, tag: u16) -> Option<String> {
        let (_, b) = self.get(d, tag)?;
        let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
        Some(String::from_utf8_lossy(&b[..end]).trim().to_string())
    }

    pub fn uint(&self, d: Dir, tag: u16) -> Option<u32> {
        let e = self.entries(self.place(d)?).ok()?.0.into_iter().find(|e| e.tag == tag)?;
        self.number(&e)
    }

    pub fn rationals(&self, d: Dir, tag: u16) -> Option<Vec<f64>> {
        let (kind, b) = self.get(d, tag)?;
        if !matches!(kind, 5 | 10) {
            return None;
        }
        let n = |c: &[u8]| {
            let v = self.long(c);
            if kind == 10 { f64::from(v as i32) } else { f64::from(v) }
        };
        Some(b.as_chunks::<8>().0.iter().map(|c| n(c) / n(&c[4..])).collect())
    }

    /// A number at the start of these bytes, in the byte order of the block.
    pub(crate) fn long(&self, b: &[u8]) -> u32 {
        let b = [b[0], b[1], b[2], b[3]];
        if self.little { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) }
    }

    fn encode(&self, v: &Value) -> (u16, u32, Vec<u8>) {
        match v {
            Value::Text(s) => {
                let mut b = s.as_bytes().to_vec();
                b.push(0);
                (2, b.len() as u32, b)
            }
            Value::Bytes(b) => (1, b.len() as u32, b.clone()),
            Value::Undefined(b) => (7, b.len() as u32, b.clone()),
            Value::Short(n) => (3, 1, self.p16(*n).to_vec()),
            Value::Long(n) => (4, 1, self.p32(*n).to_vec()),
            Value::Rationals(r) => {
                (5, r.len() as u32, r.iter().flat_map(|x| [self.p32(x.0), self.p32(x.1)]).flatten().collect())
            }
        }
    }

    /// Put bytes at the end (at an even place, as TIFF wants it).
    fn append(&mut self, data: &[u8]) -> Result<usize, Error> {
        if self.b.len() % 2 == 1 {
            self.b.push(0);
        }
        let at = self.b.len();
        self.b.extend_from_slice(data);
        u32::try_from(self.b.len()).map_err(|_| Error::TooBig)?;
        Ok(at)
    }

    /// Set (`Some`) or remove (`None`) values of one table. A missing table is made when something is set.
    pub fn change(&mut self, d: Dir, set: &BTreeMap<u16, Option<Value>>) -> Result<(), Error> {
        let Some(at) = self.place(d) else {
            return if set.values().any(Option::is_some) { self.make(d, set) } else { Ok(()) };
        };
        let (old, next) = self.entries(at)?;
        let mut new = old.clone();
        let mut changed = false;
        for (&tag, v) in set {
            let was = new.iter().position(|e| e.tag == tag);
            let Some(v) = v else {
                if was.is_some() {
                    for e in new.iter().filter(|e| e.tag == tag) {
                        self.dead.extend(self.outside(e));
                    }
                    new.retain(|e| e.tag != tag);
                    changed = true;
                }
                continue;
            };
            let (kind, count, data) = self.encode(v);
            if self.get(d, tag).is_some_and(|x| x == (kind, data.clone())) {
                continue;
            }
            changed = true;
            let there = was.and_then(|i| self.outside(&new[i]));
            let mut raw = [0; 4];
            if data.len() <= 4 {
                raw[..data.len()].copy_from_slice(&data);
                self.dead.extend(there);
            } else {
                let to = match there {
                    // The old place is big enough, and nothing else uses it.
                    Some(r) if r.len() >= data.len() && self.users(&r) == 1 => {
                        self.b[r.start..r.start + data.len()].copy_from_slice(&data);
                        self.dead.push(r.start + data.len()..r.end);
                        r.start
                    }
                    r => {
                        self.dead.extend(r);
                        self.append(&data)?
                    }
                };
                raw = self.p32(to as u32);
            }
            let e = Entry { tag, kind, count, raw };
            match was {
                Some(i) => new[i] = e,
                None => {
                    let i = new.iter().position(|x| x.tag > tag).unwrap_or(new.len());
                    new.insert(i, e);
                }
            }
        }
        if !changed {
            return Ok(());
        }
        let table = self.table(&new, next);
        let was = at..(at + 6 + old.len() * 12).min(self.b.len());
        if table.len() <= was.len() {
            self.b[at..at + table.len()].copy_from_slice(&table);
            self.dead.push(at + table.len()..was.end);
        } else {
            let to = self.append(&table)?;
            self.dead.push(was);
            self.link(d, to as u32)?;
        }
        Ok(())
    }

    fn table(&self, v: &[Entry], next: u32) -> Vec<u8> {
        let mut t = self.p16(v.len() as u16).to_vec();
        for e in v {
            t.extend(self.p16(e.tag));
            t.extend(self.p16(e.kind));
            t.extend(self.p32(e.count));
            t.extend(e.raw);
        }
        t.extend(self.p32(next));
        t
    }

    fn make(&mut self, d: Dir, set: &BTreeMap<u16, Option<Value>>) -> Result<(), Error> {
        if matches!(d, Dir::Interop) && self.place(Dir::Exif).is_none() {
            self.make(Dir::Exif, &BTreeMap::new())?;
        }
        let table = self.table(&[], 0);
        let to = self.append(&table)?;
        self.link(d, to as u32)?;
        let mut set = set.clone();
        match d {
            Dir::Exif => set.entry(0x9000).or_insert(Some(Value::Undefined(b"0232".to_vec()))),
            Dir::Gps => set.entry(0).or_insert(Some(Value::Bytes(vec![2, 3, 0, 0]))),
            _ => return self.change(d, &set),
        };
        self.change(d, &set)
    }

    /// Make the table `d` start at `to`.
    fn link(&mut self, d: Dir, to: u32) -> Result<(), Error> {
        let (up, tag) = match d {
            Dir::Main => {
                let v = self.p32(to);
                self.b[4..8].copy_from_slice(&v);
                return Ok(());
            }
            Dir::Thumb => {
                let main = self.main()?;
                let at = main + 2 + self.entries(main)?.0.len() * 12;
                let v = self.p32(to);
                if let Some(x) = self.b.get_mut(at..at + 4) {
                    x.copy_from_slice(&v);
                }
                return Ok(());
            }
            Dir::Exif => (Dir::Main, EXIF_IFD),
            Dir::Gps => (Dir::Main, GPS_IFD),
            Dir::Interop => (Dir::Exif, INTEROP_IFD),
        };
        self.change(up, &BTreeMap::from([(tag, Some(Value::Long(to)))]))
    }

    /// Remove a whole table and everything in it.
    pub fn drop_dir(&mut self, d: Dir) -> Result<(), Error> {
        let Some(at) = self.place(d) else { return Ok(()) };
        // A table that cannot be read is only unlinked, and that would leave its content in the file: refuse.
        let (v, _) = self.entries(at)?;
        for e in &v {
            self.dead.extend(self.outside(e));
        }
        if d == Dir::Thumb {
            let get = |t| v.iter().find(|e| e.tag == t).and_then(|e| self.number(e)).map(|x| x as usize);
            if let (Some(a), Some(n)) = (get(THUMB_AT), get(THUMB_LEN)) {
                self.dead.push(a.min(self.b.len())..a.saturating_add(n).min(self.b.len()));
            }
        }
        self.dead.push(at..(at + 6 + v.len() * 12).min(self.b.len()));
        match d {
            Dir::Main => Err(Error::Unsupported("the main table cannot be removed")),
            Dir::Thumb => self.link(d, 0),
            Dir::Exif | Dir::Gps | Dir::Interop => {
                let (up, tag) = match d {
                    Dir::Exif => (Dir::Main, EXIF_IFD),
                    Dir::Gps => (Dir::Main, GPS_IFD),
                    _ => (Dir::Exif, INTEROP_IFD),
                };
                self.change(up, &BTreeMap::from([(tag, None)]))
            }
        }
    }

    /// Everything the tables point at now, and the tables themselves.
    fn live(&self) -> Vec<Range<usize>> {
        let head = 0..8;
        let mut v = Vec::from([head]);
        v.extend(self.keep.iter().cloned());
        for d in [Dir::Main, Dir::Exif, Dir::Gps, Dir::Interop, Dir::Thumb] {
            let Some(at) = self.place(d) else { continue };
            let Ok((e, _)) = self.entries(at) else { continue };
            v.push(at..at + 6 + e.len() * 12);
            v.extend(e.iter().filter_map(|e| self.outside(e)));
            if d == Dir::Thumb {
                let get = |t| e.iter().find(|e| e.tag == t).and_then(|e| self.number(e)).map(|x| x as usize);
                if let (Some(a), Some(n)) = (get(THUMB_AT), get(THUMB_LEN)) {
                    v.push(a..a.saturating_add(n));
                }
            }
        }
        v
    }

    /// The list of further pictures behind a JPEG photo: they are `by` bytes further away now, and the first one (the
    /// photo itself) is `grown` bytes longer.
    pub fn move_pictures(&mut self, by: i64, grown: i64) -> Result<(), Error> {
        const BAD: Error = Error::Unsupported("the list of further pictures in the photo is unusual");
        let e = self.entries(self.main()?)?.0.into_iter().find(|e| e.tag == 0xB002).ok_or(BAD)?;
        let r = self.outside(&e).filter(|r| r.len() % 16 == 0).ok_or(BAD)?;
        for at in r.step_by(16) {
            let far = self.u32(at + 8).ok_or(BAD)?;
            let (at, d) = if far == 0 { (at + 4, grown) } else { (at + 8, by) };
            let v = i64::from(self.u32(at).ok_or(BAD)?) + d;
            let v = self.p32(u32::try_from(v).map_err(|_| BAD)?);
            self.b[at..at + 4].copy_from_slice(&v);
        }
        Ok(())
    }

    fn users(&self, r: &Range<usize>) -> usize {
        self.live().iter().filter(|x| x.start < r.end && r.start < x.end).count()
    }

    pub fn is_empty(&self) -> bool {
        self.main().and_then(|m| self.entries(m)).is_ok_and(|(v, next)| v.is_empty() && next == 0)
    }

    /// The finished block: removed data overwritten, and cut off where only removed data is left at the end.
    pub fn finish(mut self) -> Vec<u8> {
        let live = self.live();
        let mut gone = vec![false; if self.dead.is_empty() { 0 } else { self.b.len() }];
        for r in &self.dead {
            gone[r.clone()].fill(true);
        }
        for r in &live {
            let n = gone.len();
            gone[r.start.min(n)..r.end.min(n)].fill(false);
        }
        for (b, g) in self.b.iter_mut().zip(&gone) {
            if *g {
                *b = 0;
            }
        }
        let end = gone.iter().rposition(|g| !g).map_or(self.b.len(), |i| i + 1);
        self.b.truncate(end);
        self.b
    }
}

impl Default for Tiff {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(v: &[(u16, Value)]) -> BTreeMap<u16, Option<Value>> {
        v.iter().map(|(t, v)| (*t, Some(v.clone()))).collect()
    }
    fn has(b: &[u8], s: &[u8]) -> bool {
        b.windows(s.len()).any(|w| w == s)
    }

    /// A block like a camera makes it, in both byte orders, with private data that names its own place.
    fn camera(little: bool) -> (Vec<u8>, usize) {
        let mut t = Tiff::new();
        if !little {
            t = Tiff {
                b: vec![b'M', b'M', 0, 42, 0, 0, 0, 8, 0, 0, 0, 0, 0, 0],
                little: false,
                dead: vec![],
                keep: vec![],
            };
        }
        t.change(Dir::Main, &set(&[(0x010F, Value::Text("Some Camera".into())), (0x0112, Value::Short(6))])).unwrap();
        t.change(
            Dir::Exif,
            &set(&[
                (0x9003, Value::Text("2005:06:07 10:11:12".into())),
                (0x927C, Value::Undefined(b"PRIVATE maker data".to_vec())),
            ]),
        )
        .unwrap();
        t.change(
            Dir::Gps,
            &set(&[(1, Value::Text("S".into())), (2, Value::Rationals(vec![(34, 1), (55, 1), (1234, 100)]))]),
        )
        .unwrap();
        let b = t.finish();
        let at = b.windows(7).position(|w| w == b"PRIVATE").unwrap();
        (b, at)
    }

    #[test]
    fn changes_leave_private_data_in_its_place() {
        for little in [true, false] {
            let (b, at) = camera(little);
            let mut t = Tiff::parse(&b).unwrap();
            let long = "A much longer description than there was before".to_string();
            t.change(Dir::Main, &set(&[(0x010E, Value::Text(long.clone())), (0x4746, Value::Short(4))])).unwrap();
            t.change(Dir::Exif, &set(&[(0x9003, Value::Text("1999:01:02 03:04:05".into()))])).unwrap();
            let n = t.finish();
            assert_eq!(&n[at..at + 18], b"PRIVATE maker data");
            let t = Tiff::parse(&n).unwrap();
            assert_eq!(t.text(Dir::Main, 0x010E).unwrap(), long);
            assert_eq!(t.uint(Dir::Main, 0x4746), Some(4));
            assert_eq!(t.uint(Dir::Main, 0x0112), Some(6));
            assert_eq!(t.text(Dir::Exif, 0x9003).unwrap(), "1999:01:02 03:04:05");
            assert_eq!(t.text(Dir::Main, 0x010F).unwrap(), "Some Camera");
            assert!(!has(&n, b"2005:06:07"), "the old date is gone from the file");
            let g = t.rationals(Dir::Gps, 2).unwrap();
            assert!((g[0] - 34.0).abs() < 1e-9 && (g[2] - 12.34).abs() < 1e-9);
        }
    }

    #[test]
    fn removed_data_is_really_gone() {
        for little in [true, false] {
            let (b, _) = camera(little);
            let mut t = Tiff::parse(&b).unwrap();
            let place = [t.p32(1234), t.p32(100)].concat();
            assert!(has(&b, &place));
            t.drop_dir(Dir::Gps).unwrap();
            t.change(Dir::Main, &BTreeMap::from([(0x010F, None)])).unwrap();
            let n = t.finish();
            assert!(!has(&n, &place) && !has(&n, b"Some Camera") && n.len() <= b.len());
            let t = Tiff::parse(&n).unwrap();
            assert!(t.place(Dir::Gps).is_none() && t.uint(Dir::Main, 0x0112) == Some(6));
            assert_eq!(t.text(Dir::Exif, 0x9003).unwrap(), "2005:06:07 10:11:12");
        }
    }

    #[test]
    fn writing_again_and_again_does_not_grow() {
        let (b, _) = camera(true);
        let once = |b: &[u8], i: usize| {
            let mut t = Tiff::parse(b).unwrap();
            t.change(Dir::Main, &set(&[(0x010E, Value::Text(format!("Text number {:04}", i)))])).unwrap();
            t.finish()
        };
        let first = once(&b, 0);
        let mut n = first.clone();
        for i in 1..200 {
            n = once(&n, i);
        }
        assert_eq!(n.len(), first.len());
        assert_eq!(once(&n, 199), n, "the same again changes nothing");
    }

    #[test]
    fn shared_values_survive() {
        // Two entries that point at the same text: changing one leaves the other.
        let mut t = Tiff::new();
        t.change(
            Dir::Main,
            &set(&[(0x010E, Value::Text("shared text".into())), (0x013B, Value::Text("shared text".into()))]),
        )
        .unwrap();
        let at = t.main().unwrap();
        let first: Vec<u8> = t.b[at + 2 + 8..at + 2 + 12].to_vec();
        t.b[at + 2 + 12 + 8..at + 2 + 24].copy_from_slice(&first);
        let mut t = Tiff::parse(&t.finish()).unwrap();
        t.change(Dir::Main, &set(&[(0x010E, Value::Text("changed".into()))])).unwrap();
        let t = Tiff::parse(&t.finish()).unwrap();
        assert_eq!(t.text(Dir::Main, 0x013B).unwrap(), "shared text");
        assert_eq!(t.text(Dir::Main, 0x010E).unwrap(), "changed");
    }

    #[test]
    fn damaged_blocks_never_crash() {
        let (b, _) = camera(true);
        let mut x = 0x2545_f491_4f6c_dd1du64;
        for i in 0..20_000 {
            let mut d = b.clone();
            for _ in 0..1 + i % 4 {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                let at = x as usize % d.len();
                d[at] = (x >> 32) as u8;
            }
            if i % 5 == 0 {
                d.truncate(x as usize % d.len());
            }
            if let Ok(mut t) = Tiff::parse(&d) {
                let _ = t.change(Dir::Exif, &set(&[(0x9003, Value::Text("2000:01:01 00:00:00".into()))]));
                let _ = t.drop_dir(Dir::Gps);
                let _ = t.drop_dir(Dir::Thumb);
                let _ = t.finish();
            }
        }
    }
}
