//! JPEG: a row of segments, then the picture data, then sometimes more (a second picture, a short video).

use crate::tiff::Tiff;
use crate::{Edit, Error, Info, New, be16, info, iptc, new_exif, new_xmp};
use std::borrow::Cow;

const EXIF: &[u8] = b"Exif\0\0";
const XMP: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
const XMP_MORE: &[u8] = b"http://ns.adobe.com/xmp/extension/\0";
const PHOTOSHOP: &[u8] = b"Photoshop 3.0\0";
const MPF: &[u8] = b"MPF\0";
/// The most that fits into one segment.
const MOST: usize = 65533;

type Seg<'a> = (u8, Cow<'a, [u8]>);

/// The segments up to the picture data, and everything from there.
fn parse(b: &[u8]) -> Result<(Vec<Seg<'_>>, &[u8]), Error> {
    const BAD: Error = Error::Damaged("the JPEG file is damaged at the start");
    let mut at = 2;
    let mut v = Vec::new();
    loop {
        if b.get(at) != Some(&0xFF) {
            return Err(BAD);
        }
        while b.get(at + 1) == Some(&0xFF) {
            at += 1;
        }
        let m = *b.get(at + 1).ok_or(BAD)?;
        match m {
            0xDA => return Ok((v, &b[at..])),
            0x00 | 0xD0..=0xD9 => return Err(BAD),
            _ => {}
        }
        let n = be16(b, at + 2).filter(|n| *n >= 2).ok_or(BAD)?;
        v.push((m, Cow::Borrowed(b.get(at + 4..at + 2 + n).ok_or(BAD)?)));
        at += 2 + n;
    }
}

/// Where the picture ends in the data that starts at its first scan.
fn end(b: &[u8]) -> usize {
    let mut at = 0;
    while at + 3 < b.len() {
        // At a marker with a length: go over it, then over the data that follows a scan.
        at += 2 + be16(b, at + 2).unwrap_or(2);
        loop {
            let Some(i) = b.get(at..).and_then(|r| r.iter().position(|&x| x == 0xFF)) else { return b.len() };
            at += i;
            match b.get(at + 1) {
                None => return b.len(),
                Some(0xD9) => return at + 2,
                Some(0xFF) => at += 1,
                Some(0 | 0xD0..=0xD7) => at += 2,
                Some(_) => break,
            }
        }
    }
    b.len()
}

fn is_frame(m: u8) -> bool {
    matches!(m, 0xC0..=0xCF) && !matches!(m, 0xC4 | 0xC8 | 0xCC)
}

/// The one segment that starts like this.
fn find(v: &[Seg], m: u8, id: &[u8]) -> Result<Option<usize>, Error> {
    let mut all = v.iter().enumerate().filter(|(_, s)| s.0 == m && s.1.starts_with(id)).map(|x| x.0);
    let one = all.next();
    if all.next().is_some() {
        return Err(Error::Unsupported("the information in the photo is split into several parts"));
    }
    Ok(one)
}

pub fn read(b: &[u8]) -> Result<Info, Error> {
    let (v, _) = parse(b)?;
    let get = |id: &[u8]| v.iter().find(|s| s.0 == 0xE1 && s.1.starts_with(id)).map(|s| &s.1[id.len()..]);
    let size = v.iter().find(|s| is_frame(s.0)).and_then(|s| Some((be16(&s.1, 3)? as u32, be16(&s.1, 1)? as u32)));
    let mut i = info(get(EXIF), get(XMP), size.unwrap_or_default());
    i.comment =
        v.iter().find(|s| s.0 == 0xFE).map(|s| String::from_utf8_lossy(&s.1).trim_end_matches('\0').to_string());
    let many = |id: &[u8], m: u8| v.iter().filter(|s| s.0 == m && s.1.starts_with(id)).count();
    i.unsure |= many(EXIF, 0xE1) > 1 || many(XMP, 0xE1) > 1 || many(XMP_MORE, 0xE1) > 0 || many(PHOTOSHOP, 0xED) > 1;
    if let Some(s) = v.iter().find(|s| s.0 == 0xED && s.1.starts_with(PHOTOSHOP)) {
        match iptc::fields(&s.1[PHOTOSHOP.len()..]) {
            Ok(f) => i.iptc = f,
            Err(_) => i.unsure = true,
        }
    }
    Ok(i)
}

/// The colour profile, the size in print and what a decoder needs.
fn needed(s: &Seg) -> bool {
    match s.0 {
        0xE0 => s.1.starts_with(b"JFIF\0"),
        0xE2 => s.1.starts_with(b"ICC_PROFILE\0"),
        0xEE => s.1.starts_with(b"Adobe"),
        0xE1..=0xEF | 0xFE => false,
        _ => true,
    }
}

pub fn apply(b: &[u8], e: &Edit) -> Result<Option<Vec<u8>>, Error> {
    let (mut v, mut rest) = parse(b)?;
    if e.strip {
        let first = v.iter().find(|s| s.0 == 0xE1 && s.1.starts_with(EXIF)).map(|s| s.1[EXIF.len()..].to_vec());
        v.retain(needed);
        for s in v.iter_mut().filter(|s| s.0 == 0xE0 && s.1.len() > 14) {
            // A small preview may be in here too.
            let mut j = s.1[..14].to_vec();
            j[12..].fill(0);
            s.1 = Cow::Owned(j);
        }
        let exif = match new_exif(first.as_deref(), e)? {
            New::Set(n) => Some(n),
            New::Keep => first,
            New::Drop => None,
        };
        if let Some(n) = exif {
            let at = v.iter().take_while(|s| s.0 == 0xE0).count();
            v.insert(at, (0xE1, Cow::Owned([EXIF, &n].concat())));
        }
        rest = &rest[..end(rest)];
        return build(&v, rest).map(Some);
    }
    // This kind of attachment says where it is, counted from the start of the file, and holds information of its own.
    if b.len() > 12 && b[b.len() - 12..].starts_with(b"AXS") {
        return Err(Error::Unsupported("the photo has an unusual attachment"));
    }
    let before = place_of_mpf(&v);
    let mut changed = false;
    // New blocks go in front of all others (after JFIF): Exif, XMP, comment.
    let mut at = v.iter().take_while(|s| s.0 == 0xE0).count();
    for (id, what) in [(EXIF, "exif"), (XMP, "xmp")] {
        let there = find(&v, 0xE1, id)?;
        let old = there.map(|i| v[i].1[id.len()..].to_vec());
        let new = if what == "exif" { new_exif(old.as_deref(), e)? } else { new_xmp(old.as_deref(), e)? };
        if what == "xmp"
            && !(e.xmp.is_empty() && e.xmp_drop.is_empty() && e.xmp_add.is_empty() && e.regions.is_empty())
            && v.iter().any(|s| s.0 == 0xE1 && s.1.starts_with(XMP_MORE))
        {
            // What is to be changed could be in there.
            return Err(Error::Unsupported("the photo has a second, longer XMP text"));
        }
        match new {
            New::Keep => {}
            New::Drop => {
                there.map(|i| v.remove(i));
                changed = true;
                continue;
            }
            New::Set(n) => {
                let s = (0xE1, Cow::Owned([id, &n].concat()));
                match there {
                    Some(i) => v[i] = s,
                    None => v.insert(at, s),
                }
                changed = true;
            }
        }
        if let Some(i) = find(&v, 0xE1, id)? {
            at = at.max(i + 1);
        }
    }
    if let Some(c) = &e.comment {
        let there: Vec<usize> = v.iter().enumerate().filter(|s| s.1.0 == 0xFE).map(|s| s.0).collect();
        if !(there.is_empty() && c.is_empty() || there.len() == 1 && v[there[0]].1 == c.as_bytes()) {
            v.retain(|s| s.0 != 0xFE);
            if !c.is_empty() {
                v.insert(at.min(v.len()), (0xFE, Cow::Owned(c.as_bytes().to_vec())));
            }
            changed = true;
        }
    }
    if !e.iptc_drop.is_empty()
        && let Some(i) = find(&v, 0xED, PHOTOSHOP)?
        && let Some(n) = iptc::remove_from_photoshop(&v[i].1[PHOTOSHOP.len()..], &e.iptc_drop)?
    {
        if n.is_empty() {
            v.remove(i);
        } else {
            v[i].1 = Cow::Owned([PHOTOSHOP, &n].concat());
        }
        changed = true;
    }
    if !changed {
        return Ok(None);
    }
    // The list of further pictures behind this one says how far away they are.
    if let Some(((_, old), (i, new))) = before.zip(place_of_mpf(&v)) {
        let total = build(&v, rest)?.len() as i64 - b.len() as i64;
        let mut t = Tiff::parse(&v[i].1[MPF.len()..])?;
        t.move_pictures(new as i64 - old as i64, total)?;
        v[i].1 = Cow::Owned([MPF, &t.finish()].concat());
    }
    build(&v, rest).map(Some)
}

fn mpf(v: &[Seg]) -> Option<usize> {
    v.iter().position(|s| s.0 == 0xE2 && s.1.starts_with(MPF))
}

/// The segment with the list of further pictures, and how far it is from there to the picture data.
fn place_of_mpf(v: &[Seg]) -> Option<(usize, usize)> {
    let i = mpf(v)?;
    Some((i, v[i].1.len() + v[i + 1..].iter().map(|s| s.1.len() + 4).sum::<usize>()))
}

fn build(v: &[Seg], rest: &[u8]) -> Result<Vec<u8>, Error> {
    let mut o = Vec::with_capacity(2 + v.iter().map(|s| s.1.len() + 4).sum::<usize>() + rest.len());
    o.extend([0xFF, 0xD8]);
    for (m, d) in v {
        if d.len() > MOST {
            return Err(Error::TooBig);
        }
        o.extend([0xFF, *m]);
        o.extend((d.len() as u16 + 2).to_be_bytes());
        o.extend_from_slice(d);
    }
    o.extend_from_slice(rest);
    Ok(o)
}

pub fn same_picture(a: &[u8], b: &[u8]) -> bool {
    let (Ok((v, r)), Ok((w, s))) = (parse(a), parse(b)) else { return false };
    let part = |x: &Seg| !matches!(x.0, 0xE0..=0xEF | 0xFE);
    let colour = |x: &Seg| matches!(x.0, 0xE2 | 0xEE) && needed(x);
    v.iter().filter(|x| part(x) || colour(x)).eq(w.iter().filter(|x| part(x) || colour(x)))
        && r[..end(r)] == s[..end(s)]
}
