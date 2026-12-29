//! TIFF pictures and the RAW files of cameras that are built like one (DNG, CR2, NEF, ARW, ORF, PEF): the whole file is
//! one block of tables. New data goes to the end, so nothing the camera wrote ever changes its place.

use crate::tiff::{Dir, Tiff, Value};
use crate::{Edit, Error, Info, New, edit_exif, new_xmp};
use std::collections::BTreeMap;

pub fn is(b: &[u8]) -> bool {
    matches!(
        b.get(..4),
        Some([b'I', b'I', 42, 0] | [b'M', b'M', 0, 42] | [b'I', b'I', b'R', b'O' | b'S'] | [b'M', b'M', b'O', b'R'])
    )
}

const XMP: u16 = 700;
const IPTC: u16 = 0x83BB;
const PHOTOSHOP: u16 = 0x8649;

pub fn read(b: &[u8]) -> Result<Info, Error> {
    let t = Tiff::parse_file(b)?;
    let x = t.get(Dir::Main, XMP).map(|x| x.1);
    let whole = t.uint(Dir::Main, 254).unwrap_or(0) & 1 == 0 && t.get(Dir::Main, 330).is_none();
    let size = |tag| t.uint(Dir::Main, tag).filter(|_| whole).unwrap_or(0);
    let size = (size(256), size(257));
    let unsure = t.get(Dir::Main, IPTC).is_some() || t.get(Dir::Main, PHOTOSHOP).is_some();
    let mut i = crate::info(None, x.as_deref(), size);
    i.exif = Some(t);
    i.unsure |= unsure;
    Ok(i)
}

pub fn apply(b: &[u8], e: &Edit) -> Result<Option<Vec<u8>>, Error> {
    if e.strip || e.comment.is_some() || e.drop.contains(&Dir::Thumb) {
        return Err(Error::Unsupported("this change is not possible in a TIFF or RAW file"));
    }
    let mut t = Tiff::parse_file(b)?;
    if !e.iptc_drop.is_empty() && (t.get(Dir::Main, IPTC).is_some() || t.get(Dir::Main, PHOTOSHOP).is_some()) {
        return Err(Error::Unsupported("the photo has old IPTC information"));
    }
    edit_exif(&mut t, e)?;
    let old = t.get(Dir::Main, XMP).map(|x| x.1);
    let set = |v| BTreeMap::from([(XMP, v)]);
    match new_xmp(old.as_deref(), e)? {
        New::Keep => {}
        New::Drop => t.change(Dir::Main, &set(None))?,
        New::Set(n) => t.change(Dir::Main, &set(Some(Value::Bytes(n))))?,
    }
    Ok(Some(t.finish()))
}

/// Pictures, further tables and everything they point at must be the same, at the same places.
pub fn same_picture(a: &[u8], b: &[u8]) -> bool {
    let (Ok(x), Ok(y)) = (Tiff::parse_file(a), Tiff::parse_file(b)) else { return false };
    let main = |t: &Tiff| {
        [254, 256, 257, 258, 259, 262, 273, 274, 277, 278, 279, 322, 323, 324, 325, 330, 0x927C]
            .map(|tag| t.get(Dir::Main, tag))
    };
    x.kept() == y.kept()
        && x.kept().iter().all(|r| a.get(r.clone()).is_some_and(|p| Some(p) == b.get(r.clone())))
        && main(&x)[..7] == main(&y)[..7]
        && main(&x)[8..] == main(&y)[8..]
        && x.get(Dir::Exif, 0x927C) == y.get(Dir::Exif, 0x927C)
}
