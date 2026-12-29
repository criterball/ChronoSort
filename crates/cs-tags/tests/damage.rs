//! Photos of every kind, whole and damaged, with every kind of change. More photos: set `CS_TAGS_PHOTOS` to a folder.

use cs_tags::{Edit, apply, read};

fn edits() -> Vec<Edit> {
    let sets: [&[&str]; 9] = [
        &["-EXIF:DateTimeOriginal=2004:05:06 14:30:00", "-XMP-exif:DateTimeOriginal=2004:05:06 14:30:00"],
        &["-XMP-dc:Title=Café & <x>", "-EXIF:XPTitle=Café", "-EXIF:ImageDescription=a long text, longer than before"],
        &["-XMP-dc:Subject=sea", "-XMP-dc:Subject=sun"],
        &["-EXIF:GPSLatitude=34.92", "-EXIF:GPSLatitudeRef=S", "-EXIF:GPSLongitude=138.6", "-EXIF:GPSLongitudeRef=E"],
        &["-GPS:all=", "-XMP-exif:GPS*=", "-XMP-photoshop:City=", "-IPTC:City="],
        &["-XMP-xmp:Rating=4", "-EXIF:Rating=4", "-XMP-microsoft:RatingPercent="],
        &[
            "-XMP-iptcExt:PersonInImage+=Ann",
            "-XMP-mwg-rs:RegionList+={Area={X=0.1,Y=0.2,W=0.3,H=0.4,Unit=normalized},Name=Ann,Type=Face}",
        ],
        &["-ExifIFD:ExifImageWidth=100", "-IFD1:all="],
        &["-all=", "-tagsFromFile", "@", "-Orientation", "-ICC_Profile", "-ColorSpaceTags"],
    ];
    sets.iter().map(|a| Edit::from_args(&a.iter().map(ToString::to_string).collect::<Vec<_>>()).unwrap()).collect()
}

/// Everything that adds something.
fn fill(b: Vec<u8>) -> Vec<u8> {
    let e = edits();
    [0, 1, 2, 3, 5, 6].iter().fold(b, |b, i| apply(&b, &e[*i]).unwrap().unwrap_or(b))
}

fn crc(b: &[u8]) -> [u8; 4] {
    let mut c = !0u32;
    for x in b {
        c ^= u32::from(*x);
        for _ in 0..8 {
            c = if c & 1 == 1 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
        }
    }
    (!c).to_be_bytes()
}

/// A TIFF picture with one strip; like in a RAW file, a second table with another one hangs on the first.
fn tiff(little: bool) -> Vec<u8> {
    let w2 = |n: u16| if little { n.to_le_bytes() } else { n.to_be_bytes() };
    let w4 = |n: u32| if little { n.to_le_bytes() } else { n.to_be_bytes() };
    let table = |v: &[(u16, u32)]| {
        let mut o = w2(v.len() as u16).to_vec();
        for (tag, n) in v {
            o.extend([&w2(*tag)[..], &w2(4), &w4(1), &w4(*n)].concat());
        }
        o.extend(w4(0));
        o
    };
    let first = |sub| table(&[(256, 40), (257, 30), (273, 8), (279, 50), (330, sub)]);
    let at = 58 + first(0).len() as u32;
    let second = table(&[(256, 4), (257, 3), (273, at + 54), (279, 20)]);
    let head = [if little { b"II" } else { b"MM" }, &w2(42)[..], &w4(58)].concat();
    let b = [&head[..], &[7; 50], &first(at), &second, &[9; 20]].concat();
    assert_eq!(b.len(), at as usize + 54 + 20);
    b
}

/// A HEIC photo with one picture.
fn heic() -> Vec<u8> {
    let part = |n: &[u8; 4], d: &[&[u8]]| {
        let d = d.concat();
        [&(d.len() as u32 + 8).to_be_bytes()[..], n, &d].concat()
    };
    let ftyp = part(b"ftyp", &[b"heic", &[0; 4], b"mif1heic"]);
    let meta = |at: u32| {
        let infe = part(b"infe", &[&[2, 0, 0, 0, 0, 1, 0, 0], b"hvc1\0"]);
        let ispe = part(b"ispe", &[&[0; 4], &40u32.to_be_bytes(), &30u32.to_be_bytes()]);
        let ipma = part(b"ipma", &[&[0, 0, 0, 0, 0, 0, 0, 1, 0, 1, 1, 1]]);
        part(
            b"meta",
            &[
                &[0; 4],
                &part(b"hdlr", &[&[0; 8], b"pict", &[0; 13]]),
                &part(b"pitm", &[&[0, 0, 0, 0, 0, 1]]),
                &part(b"iinf", &[&[0, 0, 0, 0, 0, 1], &infe]),
                &part(b"iprp", &[&part(b"ipco", &[&ispe]), &ipma]),
                &part(
                    b"iloc",
                    &[&[0, 0, 0, 0, 0x44, 0, 0, 1, 0, 1, 0, 0, 0, 1], &at.to_be_bytes(), &50u32.to_be_bytes()],
                ),
            ],
        )
    };
    let at = ftyp.len() + meta(0).len() + 8;
    [ftyp, meta(at as u32), part(b"mdat", &[&[7; 50]])].concat()
}

/// Small files that are built like photos; the picture data itself is only filling.
fn photos() -> Vec<(String, Vec<u8>)> {
    let seg = |m: u8, d: &[u8]| [&[0xFF, m][..], &(d.len() as u16 + 2).to_be_bytes(), d].concat();
    let jpeg = [
        &[0xFF, 0xD8][..],
        &seg(0xE0, b"JFIF\0\x01\x02\0\0\x01\0\x01\0\0"),
        &seg(0xFE, b"a comment"),
        &seg(0xDB, &[1; 65]),
        &seg(0xC0, &[8, 0, 30, 0, 40, 1, 1, 0x11, 0]),
        &seg(0xDA, &[1, 1, 0, 0, 63, 0]),
        &[1, 2, 0xFF, 0, 3, 0xFF, 0xD0, 4],
        &seg(0xDA, &[1, 1, 0, 0, 63, 0]),
        &[5, 0xFF, 0xD9],
        b"something behind it",
    ]
    .concat();
    let chunk = |n: &[u8; 4], d: &[u8]| {
        let x = [&n[..], d].concat();
        [&(d.len() as u32).to_be_bytes()[..], &x, &crc(&x)].concat()
    };
    let png = [
        &b"\x89PNG\r\n\x1a\n"[..],
        &chunk(b"IHDR", &[0, 0, 0, 40, 0, 0, 0, 30, 8, 2, 0, 0, 0]),
        &chunk(b"tEXt", b"Author\0Someone"),
        &chunk(b"IDAT", &[7; 50]),
        &chunk(b"IEND", &[]),
    ]
    .concat();
    let riff = |v: &[u8]| [&b"RIFF"[..], &(v.len() as u32 + 4).to_le_bytes(), b"WEBP", v].concat();
    let part = |n: &[u8; 4], d: &[u8]| {
        let mut v = [&n[..], &(d.len() as u32).to_le_bytes(), d].concat();
        v.extend(vec![0; d.len() % 2]);
        v
    };
    let webp = riff(&part(b"VP8 ", &[0, 0, 0, 0x9D, 1, 0x2A, 40, 0, 30, 0, 9, 9, 9]));
    let less = riff(&part(b"VP8L", &[0x2F, 39, 0x40, 7, 0x10, 1, 2]));
    let more = [("tiff", tiff(true)), ("big-endian tiff", tiff(false)), ("heic", heic())];
    let mut all: Vec<(String, Vec<u8>)> = [("jpeg", jpeg), ("png", png), ("webp", webp), ("lossless webp", less)]
        .into_iter()
        .chain(more)
        .map(|(n, b)| (n.into(), b))
        .collect();
    // The same with everything in it.
    for (n, b) in all.clone() {
        let full = fill(b);
        all.push((format!("{n} with information"), full));
    }
    for f in std::env::var_os("CS_TAGS_PHOTOS").into_iter().flat_map(|d| std::fs::read_dir(d).unwrap()) {
        let p = f.unwrap().path();
        let b = std::fs::read(&p).unwrap();
        if cs_tags::kind(&b).is_some() && b.len() < 200_000 {
            all.push((p.display().to_string(), b));
        }
    }
    all
}

#[test]
fn what_is_written_is_there_and_goes_again() {
    for (name, b) in photos().into_iter().filter(|p| !p.0.contains("with")).take(4) {
        let e = edits();
        let full = fill(b.clone());
        let i = read(&full).unwrap();
        let (lat, lon) = i.gps().unwrap();
        assert!((lat + 34.92).abs() < 1e-7 && (lon - 138.6).abs() < 1e-7 || i.gps().is_none(), "{name}: {lat} {lon}");
        assert_eq!(i.size, (40, 30), "{name}");
        assert_eq!(i.xmp.as_ref().unwrap().regions().len(), 1, "{name}");
        for x in &e {
            let once = apply(&full, x).unwrap().unwrap_or_else(|| full.clone());
            if x.regions.is_empty() {
                assert_eq!(apply(&once, x).unwrap(), None, "{name}: a second time changes nothing");
            }
        }
        let bare = apply(&full, &e[8]).unwrap().unwrap();
        let text = String::from_utf8_lossy(&bare);
        for gone in ["Ann", "sea", "2004", "Someone", "a comment", "behind", "Exif"] {
            assert!(!text.contains(gone), "{name}: {gone} is still in it");
        }
    }
}

#[test]
fn tiff_and_heic_too() {
    for (name, b) in [("tiff", tiff(true)), ("big-endian tiff", tiff(false)), ("heic", heic())] {
        let e = edits();
        let full = fill(b.clone());
        let i = read(&full).unwrap();
        let (lat, lon) = i.gps().unwrap();
        assert!((lat + 34.92).abs() < 1e-7 && (lon - 138.6).abs() < 1e-7, "{name}: {lat} {lon}");
        // Built like a RAW file, the first picture may be only a preview: no size.
        assert_eq!(i.size, if name == "heic" { (40, 30) } else { (0, 0) }, "{name}");
        let x = i.xmp.as_ref().unwrap();
        assert_eq!(x.regions().len(), 1, "{name}");
        assert_eq!(x.texts(cs_tags::xmp::space("dc"), "subject"), ["sea", "sun"], "{name}");
        // Again and again: the file does not grow, and old words are gone.
        let title = |t: &str| Edit::from_args(&[format!("-XMP-dc:Title={t}"), format!("-EXIF:Artist={t}")]).unwrap();
        let mut n = apply(&full, &title("number 00")).unwrap().unwrap();
        let len = n.len();
        for k in 1..50 {
            n = apply(&n, &title(&format!("number {k:02}"))).unwrap().unwrap();
        }
        assert!(n.len() <= len + 64, "{name}: {} is much more than {len}", n.len());
        let text = String::from_utf8_lossy(&n);
        assert!(text.contains("number 49") && !text.contains("number 48") && !text.contains("number 00"), "{name}");
        assert!(apply(&full, &e[8]).is_err(), "{name}: ExifTool does this");
        let none = apply(&full, &e[4]).unwrap().unwrap();
        assert!(read(&none).unwrap().gps().is_none(), "{name}");
    }
}

#[test]
fn damaged_photos_never_crash_and_never_change_the_picture() {
    let (edits, photos) = (edits(), photos());
    let all = std::env::var("CS_TAGS_ROUNDS").ok().and_then(|n| n.parse().ok()).unwrap_or(60_000);
    let rounds: usize = all / photos.len().max(1);
    std::thread::scope(|s| {
        for part in photos.chunks(photos.len().div_ceil(4)) {
            let edits = &edits;
            s.spawn(move || {
                let mut x = 0x2545_F491_4F6C_DD1Du64;
                let mut next = || {
                    x ^= x << 13;
                    x ^= x >> 7;
                    x ^= x << 17;
                    x as usize
                };
                for (name, b) in part {
                    for i in 0..rounds {
                        let mut d = b.clone();
                        // Mostly where the information is, near the start.
                        let near = if i % 3 == 0 { d.len() } else { d.len().min(4000) };
                        for _ in 0..1 + next() % 4 {
                            d[next() % near] = [0, 1, 0x7F, 0xFF, next() as u8][next() % 5];
                        }
                        if i % 6 == 0 {
                            d.truncate(next() % d.len());
                        }
                        let e = &edits[next() % edits.len()];
                        // `apply` compares the pictures itself; the result must also be readable, and stable.
                        if let Ok(Some(n)) = apply(&d, e) {
                            assert!(read(&n).is_ok(), "{name}, round {i}");
                            if e.regions.is_empty() {
                                assert_eq!(apply(&n, e).ok().flatten(), None, "{name}, round {i}: not stable");
                            }
                        }
                        let _ = read(&d).map(|i| (i.gps(), i.orientation()));
                    }
                }
            });
        }
    });
}
