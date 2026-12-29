//! PNG: a row of named blocks, each with a checksum.

use crate::{Edit, Error, Info, New, be32, info, new_exif, new_xmp};

pub const SIG: &[u8] = b"\x89PNG\r\n\x1a\n";
const XMP: &[u8] = b"XML:com.adobe.xmp\0";
const BAD: Error = Error::Damaged("the PNG file is damaged");
/// What a decoder needs to show the picture as it is.
const NEEDED: &[&[u8; 4]] = &[
    b"IHDR", b"PLTE", b"IDAT", b"IEND", b"tRNS", b"gAMA", b"cHRM", b"sRGB", b"iCCP", b"cICP", b"mDCV", b"cLLI",
    b"sBIT", b"bKGD", b"pHYs", b"hIST", b"sPLT", b"acTL", b"fcTL", b"fdAT",
];

const CRC: [u32; 256] = {
    let mut t = [0; 256];
    let mut n = 0;
    while n < 256 {
        let mut c = n as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 == 1 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            k += 1;
        }
        t[n] = c;
        n += 1;
    }
    t
};

/// Name, content, and the whole block as it is in the file.
struct Chunk<'a> {
    name: [u8; 4],
    data: &'a [u8],
    raw: &'a [u8],
}

fn parse(b: &[u8]) -> Result<(Vec<Chunk<'_>>, &[u8]), Error> {
    let mut at = SIG.len();
    let mut v: Vec<Chunk> = Vec::new();
    loop {
        let n = be32(b, at).ok_or(BAD)?;
        let to = at.checked_add(n).and_then(|x| x.checked_add(12)).ok_or(BAD)?;
        let raw = b.get(at..to).ok_or(BAD)?;
        let name = [raw[4], raw[5], raw[6], raw[7]];
        if v.is_empty() != (&name == b"IHDR") {
            return Err(BAD);
        }
        v.push(Chunk { name, data: &raw[8..8 + n], raw });
        at = to;
        if &name == b"IEND" {
            return Ok((v, &b[at..]));
        }
    }
}

fn make(name: &[u8; 4], data: &[u8]) -> Result<Vec<u8>, Error> {
    let mut o = u32::try_from(data.len()).map_err(|_| Error::TooBig)?.to_be_bytes().to_vec();
    o.extend(name);
    o.extend_from_slice(data);
    let crc = !o[4..].iter().fold(!0u32, |c, b| CRC[((c ^ u32::from(*b)) & 255) as usize] ^ (c >> 8));
    o.extend(crc.to_be_bytes());
    Ok(o)
}

/// The XMP text of an iTXt block (`Err` when it is packed).
fn xmp_of<'a>(c: &Chunk<'a>) -> Option<Result<&'a [u8], Error>> {
    let r = (&c.name == b"iTXt").then_some(c.data)?.strip_prefix(XMP)?;
    if r.first() != Some(&0) {
        return Some(Err(Error::Unsupported("the XMP text in the PNG file is packed")));
    }
    // Packed or not, the way of packing, then two texts that end with a zero: language and translated name.
    let mut z = r.iter().enumerate().skip(2).filter(|x| *x.1 == 0).map(|x| x.0);
    let _ = z.next();
    Some(z.next().map(|i| &r[i + 1..]).ok_or(BAD))
}

fn is_old_way(c: &Chunk) -> bool {
    matches!(&c.name, b"tEXt" | b"zTXt" | b"iTXt") && c.data.starts_with(b"Raw profile type ")
}

pub fn read(b: &[u8]) -> Result<Info, Error> {
    let (v, _) = parse(b)?;
    let exif = v.iter().find(|c| &c.name == b"eXIf").map(|c| c.data);
    let x = v.iter().find_map(xmp_of).and_then(Result::ok);
    let size = (be32(v[0].data, 0).unwrap_or(0) as u32, be32(v[0].data, 4).unwrap_or(0) as u32);
    let mut i = info(exif, x, size);
    i.unsure |= v.iter().any(|c| is_old_way(c) || matches!(xmp_of(c), Some(Err(_))));
    Ok(i)
}

pub fn apply(b: &[u8], e: &Edit) -> Result<Option<Vec<u8>>, Error> {
    let (v, after) = parse(b)?;
    if !e.strip && v.iter().any(is_old_way) {
        return Err(Error::Unsupported("the PNG file stores its information in an old way"));
    }
    if e.comment.is_some() {
        return Err(Error::Unsupported("a comment can only be stored in a JPEG photo"));
    }
    let pos = |f: &dyn Fn(&Chunk) -> bool| -> Result<Option<usize>, Error> {
        let mut i = v.iter().enumerate().filter(|c| f(c.1)).map(|c| c.0);
        let one = i.next();
        if i.next().is_some() && !e.strip {
            return Err(Error::Unsupported("the information in the photo is split into several parts"));
        }
        Ok(one)
    };
    let ei = pos(&|c| &c.name == b"eXIf")?;
    let xi = pos(&|c| xmp_of(c).is_some())?;
    let exif = new_exif(ei.map(|i| v[i].data), e)?;
    let old = match xi.and_then(|i| xmp_of(&v[i])) {
        Some(Err(_)) if e.strip => None,
        x => x.transpose()?,
    };
    let xmp = new_xmp(old, e)?;
    if !e.strip && exif == New::Keep && xmp == New::Keep {
        return Ok(None);
    }
    let block = |n: New, name: &[u8; 4], head: &[u8]| match n {
        New::Set(d) => make(name, &[head, &d].concat()).map(Some),
        _ => Ok(None),
    };
    let (keep_e, keep_x) = (exif == New::Keep, xmp == New::Keep && !e.strip);
    let mut ne = block(exif, b"eXIf", b"")?;
    let mut nx = block(xmp, b"iTXt", &[XMP, &[0, 0, 0, 0]].concat())?;
    let first = v.iter().position(|c| &c.name == b"IDAT").ok_or(BAD)?;
    let mut o = Vec::with_capacity(b.len() + 4096);
    o.extend_from_slice(SIG);
    for (i, c) in v.iter().enumerate() {
        if i == first {
            // Not there before: in front of the picture data, where all programs look.
            for n in [&mut ne, &mut nx] {
                o.extend(n.take().unwrap_or_default());
            }
        }
        if Some(i) == ei && !keep_e {
            o.extend(ne.take().unwrap_or_default());
        } else if Some(i) == xi && !keep_x {
            o.extend(nx.take().unwrap_or_default());
        } else if !e.strip || Some(i) == ei || NEEDED.contains(&&c.name) {
            o.extend_from_slice(c.raw);
        }
    }
    if !e.strip {
        o.extend_from_slice(after);
    }
    Ok(Some(o))
}

pub fn same_picture(a: &[u8], b: &[u8]) -> bool {
    let (Ok((v, _)), Ok((w, _))) = (parse(a), parse(b)) else { return false };
    let pic = |c: &&Chunk| NEEDED.contains(&&c.name);
    v.iter().filter(pic).map(|c| c.raw).eq(w.iter().filter(pic).map(|c| c.raw))
}
