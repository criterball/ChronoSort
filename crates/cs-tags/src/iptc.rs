//! IPTC: the older way to store names and places, inside a block made for Photoshop.

use crate::{Error, be16, be32};

const BAD: Error = Error::Damaged("the Photoshop block in the photo is damaged");
const IPTC: usize = 0x0404;
/// A checksum over the IPTC part; wrong after a change, and programs do well without it.
const DIGEST: usize = 0x0425;

/// The block without these fields of record 2; `None` when none of them is there.
pub fn remove_from_photoshop(b: &[u8], gone: &[u8]) -> Result<Option<Vec<u8>>, Error> {
    let mut parts: Vec<(usize, Vec<u8>)> = Vec::new();
    let mut changed = false;
    let mut at = 0;
    while at < b.len() {
        if b.get(at..at + 4) != Some(b"8BIM") {
            // Zeros at the end are only filling.
            if b[at..].iter().all(|x| *x == 0) {
                break;
            }
            return Err(BAD);
        }
        let id = be16(b, at + 4).ok_or(BAD)?;
        let name = usize::from(*b.get(at + 6).ok_or(BAD)?);
        let size_at = at + 6 + (name + 2) / 2 * 2;
        let size = be32(b, size_at).ok_or(BAD)?;
        let from = size_at + 4;
        let to = from.checked_add(size).filter(|&t| t <= b.len()).ok_or(BAD)?;
        let next = (to + size % 2).min(b.len());
        if id == IPTC
            && let Some(n) = remove(&b[from..to], gone)?
        {
            changed = true;
            if !n.is_empty() {
                let mut p = b[at..size_at].to_vec();
                p.extend((n.len() as u32).to_be_bytes());
                p.extend_from_slice(&n);
                p.extend(vec![0; n.len() % 2]);
                parts.push((id, p));
            }
        } else {
            parts.push((id, b[at..next].to_vec()));
        }
        at = next;
    }
    Ok(changed.then(|| parts.into_iter().filter(|p| p.0 != DIGEST).flat_map(|p| p.1).collect()))
}

/// The texts of record 2 in a block made for Photoshop.
pub fn fields(b: &[u8]) -> Result<Vec<(u8, String)>, Error> {
    let mut out = Vec::new();
    let mut at = 0;
    while b.get(at..at + 4) == Some(b"8BIM") {
        let size_at = at + 6 + (usize::from(*b.get(at + 6).ok_or(BAD)?) + 2) / 2 * 2;
        let size = be32(b, size_at).ok_or(BAD)?;
        let part = size_at.checked_add(4 + size).and_then(|to| b.get(size_at + 4..to)).ok_or(BAD)?;
        let mut i = 0;
        while be16(b, at + 4) == Some(IPTC) && part.get(i) == Some(&0x1C) {
            let n = be16(part, i + 3).filter(|n| *n < 0x8000).ok_or(BAD)?;
            let text = part.get(i + 5..i + 5 + n).ok_or(BAD)?;
            if part[i + 1] == 2 {
                out.push((part[i + 2], String::from_utf8_lossy(text).into_owned()));
            }
            i += 5 + n;
        }
        at = size_at + 4 + size + size % 2;
    }
    Ok(out)
}

fn remove(b: &[u8], gone: &[u8]) -> Result<Option<Vec<u8>>, Error> {
    let mut o = Vec::with_capacity(b.len());
    let mut at = 0;
    while at < b.len() {
        if b[at] != 0x1C {
            if b[at..].iter().all(|x| *x == 0) {
                break;
            }
            return Err(BAD);
        }
        let (rec, field, n) = (b.get(at + 1), b.get(at + 2), be16(b, at + 3).ok_or(BAD)?);
        if n >= 0x8000 {
            return Err(Error::Unsupported("the IPTC block has very long fields"));
        }
        let to = at + 5 + n;
        let whole = b.get(at..to).ok_or(BAD)?;
        if !(rec == Some(&2) && field.is_some_and(|f| gone.contains(f))) {
            o.extend_from_slice(whole);
        }
        at = to;
    }
    Ok((o.len() < at).then_some(o))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_go_and_others_stay() {
        let f = |n: u8, t: &str| [&[0x1C, 2, n, 0, t.len() as u8][..], t.as_bytes()].concat();
        let r = |id: u16, d: &[u8]| {
            let mut v = [&b"8BIM"[..], &id.to_be_bytes(), &[0, 0], &(d.len() as u32).to_be_bytes(), d].concat();
            v.extend(vec![0; d.len() % 2]);
            v
        };
        let all =
            [r(0x03ED, b"res"), r(0x0404, &[f(5, "Title"), f(90, "Paris")].concat()), r(0x0425, &[7; 16])].concat();
        let n = remove_from_photoshop(&all, &[90, 92]).unwrap().unwrap();
        assert_eq!(n, [r(0x03ED, b"res"), r(0x0404, &f(5, "Title"))].concat());
        assert_eq!(fields(&all).unwrap(), [(5, "Title".to_string()), (90, "Paris".into())]);
        assert_eq!(remove_from_photoshop(&n, &[90]).unwrap(), None);
        assert_eq!(remove_from_photoshop(&r(0x0404, &f(90, "Rome")), &[90]).unwrap().unwrap(), b"");
        for i in 1..all.len() {
            let _ = (remove_from_photoshop(&all[..i], &[90]), fields(&all[..i]));
        }
    }
}
