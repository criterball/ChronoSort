//! WebP: a RIFF file. Information needs the longer form of the file, which says in front what is inside.

use crate::{Edit, Error, Info, New, info, new_exif, new_xmp};

const BAD: Error = Error::Damaged("the WebP file is damaged");
const HAS_EXIF: u8 = 0x08;
const HAS_XMP: u8 = 0x04;
const HAS_ALPHA: u8 = 0x10;

type Chunk<'a> = ([u8; 4], &'a [u8]);

fn le32(b: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_le_bytes(b.get(at..at.checked_add(4)?)?.try_into().ok()?) as usize)
}

/// The blocks, and what comes after the end of the file proper.
fn parse(b: &[u8]) -> Result<(Vec<Chunk<'_>>, &[u8]), Error> {
    let whole = le32(b, 4).and_then(|n| n.checked_add(8)).filter(|&n| n >= 12 && n <= b.len()).ok_or(BAD)?;
    let (r, after) = b.split_at(whole);
    let mut at = 12;
    let mut v = Vec::new();
    while at + 8 <= r.len() {
        let n = le32(r, at + 4).ok_or(BAD)?;
        let d = at.checked_add(8 + n).and_then(|to| r.get(at + 8..to)).ok_or(BAD)?;
        v.push(([r[at], r[at + 1], r[at + 2], r[at + 3]], d));
        at += 8 + n + n % 2;
    }
    if !v.iter().any(|c| is_picture(&c.0)) {
        return Err(BAD);
    }
    Ok((v, after))
}

fn is_picture(n: &[u8; 4]) -> bool {
    matches!(n, b"VP8 " | b"VP8L" | b"ANMF" | b"ALPH" | b"ANIM" | b"ICCP")
}

/// Width, height, see-through.
fn size(v: &[Chunk]) -> Option<(u32, u32, bool)> {
    for (n, d) in v {
        let le = |a: usize, k: usize| d.get(a..a + k).map(|x| x.iter().rev().fold(0u32, |s, y| s << 8 | u32::from(*y)));
        match n {
            b"VP8X" => return Some((le(4, 3)? + 1, le(7, 3)? + 1, d[0] & HAS_ALPHA != 0)),
            b"VP8 " if d.get(3..6) == Some(&[0x9D, 1, 0x2A]) => {
                return Some((le(6, 2)? & 0x3FFF, le(8, 2)? & 0x3FFF, false));
            }
            b"VP8L" if d.first() == Some(&0x2F) => {
                let x = le(1, 4)?;
                return Some(((x & 0x3FFF) + 1, (x >> 14 & 0x3FFF) + 1, x >> 28 & 1 == 1));
            }
            _ => {}
        }
    }
    None
}

/// Some programs put the JPEG heading in front of the EXIF block.
fn bare(d: &[u8]) -> &[u8] {
    d.strip_prefix(b"Exif\0\0").unwrap_or(d)
}

pub fn read(b: &[u8]) -> Result<Info, Error> {
    let (v, _) = parse(b)?;
    let get = |n: &[u8; 4]| v.iter().find(|c| &c.0 == n).map(|c| c.1);
    let (w, h, _) = size(&v).filter(|s| s.0 > 0 && s.1 > 0).ok_or(BAD)?;
    Ok(info(get(b"EXIF").map(bare), get(b"XMP "), (w, h)))
}

pub fn apply(b: &[u8], e: &Edit) -> Result<Option<Vec<u8>>, Error> {
    let (v, after) = parse(b)?;
    if e.comment.is_some() {
        return Err(Error::Unsupported("a comment can only be stored in a JPEG photo"));
    }
    let count = |n: &[u8; 4]| v.iter().filter(|c| &c.0 == n).count();
    if !e.strip && (count(b"EXIF") > 1 || count(b"XMP ") > 1) {
        return Err(Error::Unsupported("the information in the photo is split into several parts"));
    }
    let get = |n: &[u8; 4]| v.iter().find(|c| &c.0 == n).map(|c| c.1);
    let (oe, ox) = (get(b"EXIF").map(bare), get(b"XMP "));
    let done = |old: Option<&[u8]>, n: New| match n {
        New::Keep => (old.map(<[u8]>::to_vec), false),
        New::Drop => (None, true),
        New::Set(d) => (Some(d), true),
    };
    let ((exif, c1), (xmp, c2)) = (done(oe, new_exif(oe, e)?), done(ox, new_xmp(ox, e)?));
    if !e.strip && !c1 && !c2 {
        return Ok(None);
    }
    let (w, h, alpha) = size(&v).filter(|s| s.0 > 0 && s.1 > 0).ok_or(BAD)?;
    let long = get(b"VP8X").map(<[u8]>::to_vec);
    let mut o = b"RIFF\0\0\0\0WEBP".to_vec();
    let mut put = |n: &[u8; 4], d: &[u8]| {
        o.extend(n);
        o.extend((d.len() as u32).to_le_bytes());
        o.extend_from_slice(d);
        o.extend(vec![0; d.len() % 2]);
    };
    if long.is_some() || exif.is_some() || xmp.is_some() {
        let mut x = long.unwrap_or_else(|| {
            let mut x = vec![if alpha { HAS_ALPHA } else { 0 }, 0, 0, 0];
            x.extend(&(w - 1).to_le_bytes()[..3]);
            x.extend(&(h - 1).to_le_bytes()[..3]);
            x
        });
        x[0] &= !(HAS_EXIF | HAS_XMP);
        x[0] |= if exif.is_some() { HAS_EXIF } else { 0 } | if xmp.is_some() { HAS_XMP } else { 0 };
        put(b"VP8X", &x);
    }
    let (mut exif, mut xmp) = (exif, xmp);
    for (n, d) in &v {
        match n {
            b"VP8X" => {}
            b"EXIF" => exif.take().iter().for_each(|d| put(n, d)),
            b"XMP " => xmp.take().iter().for_each(|d| put(n, d)),
            _ if e.strip && !is_picture(n) => {}
            _ => put(n, d),
        }
    }
    exif.iter().for_each(|d| put(b"EXIF", d));
    xmp.iter().for_each(|d| put(b"XMP ", d));
    let n = u32::try_from(o.len() - 8).map_err(|_| Error::TooBig)?;
    o[4..8].copy_from_slice(&n.to_le_bytes());
    if !e.strip {
        o.extend_from_slice(after);
    }
    Ok(Some(o))
}

pub fn same_picture(a: &[u8], b: &[u8]) -> bool {
    let (Ok((v, _)), Ok((w, _))) = (parse(a), parse(b)) else { return false };
    size(&v) == size(&w) && v.iter().filter(|c| is_picture(&c.0)).eq(w.iter().filter(|c| is_picture(&c.0)))
}
