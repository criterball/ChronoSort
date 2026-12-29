//! Reader for OpenStreetMap extracts (`.osm.pbf`): only what a street map needs. Nodes give places, ways give lines.
//! Damaged files give an error, never a crash.

use std::io::{Read, Seek, SeekFrom};

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    Bad(&'static str),
    Stopped,
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "The map file could not be read or written: {e}"),
            Self::Bad(s) => write!(f, "The map file cannot be used: {s}."),
            Self::Stopped => f.write_str("Stopped."),
        }
    }
}
impl std::error::Error for Error {}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

const CUT: Error = Error::Bad("it is damaged or cut off");
/// Limits of the format itself.
const MAX_HEAD: usize = 64 << 10;
const MAX_BLOB: usize = 32 << 20;

/// Protocol-buffer fields: (number, value).
pub(crate) enum Field<'a> {
    Num(u64),
    Bytes(&'a [u8]),
}
pub(crate) struct Fields<'a>(pub &'a [u8]);

pub(crate) fn varint(b: &mut &[u8]) -> Option<u64> {
    let mut n = 0u64;
    for i in 0..10 {
        let (&x, rest) = b.split_first()?;
        *b = rest;
        n |= u64::from(x & 127) << (7 * i).min(63);
        if x < 128 {
            return Some(n);
        }
    }
    None
}
fn signed(n: u64) -> i64 {
    (n >> 1) as i64 ^ -((n & 1) as i64)
}

impl<'a> Fields<'a> {
    fn take(&mut self, len: usize) -> Option<Field<'a>> {
        let (v, rest) = self.0.split_at_checked(len)?;
        self.0 = rest;
        Some(Field::Bytes(v))
    }
    fn step(&mut self) -> Option<(u32, Field<'a>)> {
        let key = varint(&mut self.0)?;
        let v = match key & 7 {
            0 => Field::Num(varint(&mut self.0)?),
            1 => self.take(8)?,
            2 => {
                let len = varint(&mut self.0)?;
                self.take(usize::try_from(len).ok()?)?
            }
            5 => self.take(4)?,
            _ => return None,
        };
        Some(((key >> 3) as u32, v))
    }
}
impl<'a> Iterator for Fields<'a> {
    type Item = Result<(u32, Field<'a>), Error>;
    fn next(&mut self) -> Option<Self::Item> {
        if self.0.is_empty() {
            return None;
        }
        let r = self.step().ok_or(CUT);
        if r.is_err() {
            self.0 = &[];
        }
        Some(r)
    }
}

fn numbers(mut b: &[u8]) -> impl Iterator<Item = Result<u64, Error>> {
    std::iter::from_fn(move || {
        if b.is_empty() {
            return None;
        }
        let v = varint(&mut b);
        if v.is_none() {
            b = &[];
        }
        Some(v.ok_or(CUT))
    })
}

/// Where the data blocks are: (place, length).
pub fn blocks<R: Read + Seek>(f: &mut R) -> Result<Vec<(u64, usize)>, Error> {
    let end = f.seek(SeekFrom::End(0))?;
    f.seek(SeekFrom::Start(0))?;
    let mut at = 0u64;
    let mut out = Vec::new();
    while at < end {
        let mut n = [0; 4];
        f.read_exact(&mut n)?;
        let n = u32::from_be_bytes(n) as usize;
        if n > MAX_HEAD || at + 4 + n as u64 > end {
            return Err(if at == 0 { Error::Bad("it is not an OpenStreetMap file (.osm.pbf)") } else { CUT });
        }
        let mut head = vec![0; n];
        f.read_exact(&mut head)?;
        let (mut kind, mut len) = (&[][..], 0usize);
        for x in Fields(&head) {
            match x? {
                (1, Field::Bytes(b)) => kind = b,
                (3, Field::Num(v)) => len = v as usize,
                _ => {}
            }
        }
        let start = at + 4 + n as u64;
        if len > MAX_BLOB || start + len as u64 > end {
            return Err(CUT);
        }
        match kind {
            b"OSMData" => out.push((start, len)),
            b"OSMHeader" => {}
            _ if out.is_empty() && at == 0 => return Err(Error::Bad("it is not an OpenStreetMap file (.osm.pbf)")),
            _ => {}
        }
        at = start + len as u64;
        f.seek(SeekFrom::Start(at))?;
    }
    Ok(out)
}

/// Unpack one block.
pub fn unpack(blob: &[u8]) -> Result<Vec<u8>, Error> {
    let (mut size, mut packed) = (0usize, None);
    for x in Fields(blob) {
        match x? {
            (1, Field::Bytes(raw)) => return Ok(raw.to_vec()),
            (2, Field::Num(n)) => size = n as usize,
            (3, Field::Bytes(z)) => packed = Some(z),
            (4..=7, Field::Bytes(_)) => return Err(Error::Bad("it is packed in a way ChronoSort does not know")),
            _ => {}
        }
    }
    let z = packed.ok_or(CUT)?;
    if size > MAX_BLOB {
        return Err(CUT);
    }
    let mut out = Vec::with_capacity(size);
    flate2::read::ZlibDecoder::new(z).take(MAX_BLOB as u64 + 1).read_to_end(&mut out).map_err(|_| CUT)?;
    if out.len() != size { Err(CUT) } else { Ok(out) }
}

pub struct Way<'a> {
    pub id: i64,
    pub tags: Vec<(&'a [u8], &'a [u8])>,
    refs: &'a [u8],
}
impl Way<'_> {
    pub fn get(&self, key: &str) -> Option<&str> {
        let v = self.tags.iter().find(|t| t.0 == key.as_bytes())?.1;
        std::str::from_utf8(v).ok()
    }
    /// The numbers of its nodes.
    pub fn nodes(&self) -> Result<Vec<i64>, Error> {
        let mut at = 0i64;
        numbers(self.refs)
            .map(|n| {
                at = at.wrapping_add(signed(n?));
                Ok(at)
            })
            .collect()
    }
}

fn groups(block: &[u8]) -> Result<Vec<&[u8]>, Error> {
    let mut v = Vec::new();
    for x in Fields(block) {
        if let (2, Field::Bytes(g)) = x? {
            v.push(g);
        }
    }
    Ok(v)
}

/// Every way in an unpacked block.
pub fn ways<'a>(block: &'a [u8], mut each: impl FnMut(Way<'a>) -> Result<(), Error>) -> Result<(), Error> {
    let mut words: Vec<&[u8]> = Vec::new();
    for g in groups(block)? {
        for x in Fields(g) {
            let (3, Field::Bytes(w)) = x? else { continue };
            if words.is_empty() {
                words = all_words(block)?;
            }
            let (mut id, mut keys, mut vals, mut refs) = (0, &[][..], &[][..], &[][..]);
            for x in Fields(w) {
                match x? {
                    (1, Field::Num(n)) => id = n as i64,
                    (2, Field::Bytes(b)) => keys = b,
                    (3, Field::Bytes(b)) => vals = b,
                    (8, Field::Bytes(b)) => refs = b,
                    _ => {}
                }
            }
            let word = |n: Result<u64, Error>| words.get(n? as usize).copied().ok_or(CUT);
            let tags = numbers(keys)
                .zip(numbers(vals))
                .map(|(k, v)| Ok((word(k)?, word(v)?)))
                .collect::<Result<_, Error>>()?;
            each(Way { id, tags, refs })?;
        }
    }
    Ok(())
}

/// The texts of a block; everything else names them by number.
fn all_words(block: &[u8]) -> Result<Vec<&[u8]>, Error> {
    let mut words = Vec::new();
    for x in Fields(block) {
        if let (1, Field::Bytes(t)) = x? {
            for s in Fields(t) {
                if let (1, Field::Bytes(s)) = s? {
                    words.push(s);
                }
            }
        }
    }
    Ok(words)
}

/// The ways that make up each water area of several lines. `None`: this block has no relations at all.
pub fn water_areas(block: &[u8]) -> Result<Option<Vec<Vec<i64>>>, Error> {
    let mut words = Vec::new();
    let mut found = None;
    for g in groups(block)? {
        for x in Fields(g) {
            let (4, Field::Bytes(r)) = x? else { continue };
            let list = found.get_or_insert_with(Vec::new);
            if words.is_empty() {
                words = all_words(block)?;
            }
            let (mut keys, mut vals, mut refs, mut kinds) = (&[][..], &[][..], &[][..], &[][..]);
            for x in Fields(r) {
                match x? {
                    (2, Field::Bytes(b)) => keys = b,
                    (3, Field::Bytes(b)) => vals = b,
                    (9, Field::Bytes(b)) => refs = b,
                    (10, Field::Bytes(b)) => kinds = b,
                    _ => {}
                }
            }
            let mut water = false;
            for (k, v) in numbers(keys).zip(numbers(vals)) {
                let word = |n: u64| words.get(n as usize).copied().unwrap_or_default();
                water |= word(k?) == b"natural" && word(v?) == b"water";
            }
            if water {
                let mut at = 0i64;
                let mut ways = Vec::new();
                for (r, k) in numbers(refs).zip(numbers(kinds)) {
                    at = at.wrapping_add(signed(r?));
                    if k? == 1 {
                        ways.push(at);
                    }
                }
                list.push(ways);
            }
        }
    }
    Ok(found)
}

/// Every node in an unpacked block: number, longitude and latitude in steps of 0.0000001 degrees.
pub fn nodes(block: &[u8], mut each: impl FnMut(i64, i32, i32)) -> Result<(), Error> {
    let (mut grain, mut lat0, mut lon0) = (100i64, 0i64, 0i64);
    for x in Fields(block) {
        match x? {
            (17, Field::Num(n)) => grain = n as i64,
            (19, Field::Num(n)) => lat0 = n as i64,
            (20, Field::Num(n)) => lon0 = n as i64,
            _ => {}
        }
    }
    let step = |zero: i64, v: i64| -> i32 {
        (zero.wrapping_add(grain.wrapping_mul(v)) / 100).clamp(-1_800_000_000, 1_800_000_000) as i32
    };
    for g in groups(block)? {
        for x in Fields(g) {
            match x? {
                (1, Field::Bytes(n)) => {
                    let (mut id, mut lat, mut lon) = (0, 0, 0);
                    for x in Fields(n) {
                        match x? {
                            (1, Field::Num(v)) => id = signed(v),
                            (8, Field::Num(v)) => lat = signed(v),
                            (9, Field::Num(v)) => lon = signed(v),
                            _ => {}
                        }
                    }
                    each(id, step(lon0, lon), step(lat0, lat));
                }
                (2, Field::Bytes(d)) => {
                    let (mut ids, mut lats, mut lons) = (&[][..], &[][..], &[][..]);
                    for x in Fields(d) {
                        match x? {
                            (1, Field::Bytes(b)) => ids = b,
                            (8, Field::Bytes(b)) => lats = b,
                            (9, Field::Bytes(b)) => lons = b,
                            _ => {}
                        }
                    }
                    let (mut id, mut lat, mut lon) = (0i64, 0i64, 0i64);
                    for ((a, b), c) in numbers(ids).zip(numbers(lats)).zip(numbers(lons)) {
                        id = id.wrapping_add(signed(a?));
                        lat = lat.wrapping_add(signed(b?));
                        lon = lon.wrapping_add(signed(c?));
                        each(id, step(lon0, lon), step(lat0, lat));
                    }
                }
                _ => {}
            }
        }
    }
    Ok(())
}
