//! The changes ChronoSort makes are described once, in the form ExifTool understands (it still does the other file
//! types). Here the same description becomes an [`Edit`]. A word that is not known gives `None`, never half an edit.

use crate::Edit;
use crate::tiff::{Dir, Value};
use crate::xmp::{Region, Val};

impl Edit {
    pub fn from_args(args: &[String]) -> Option<Self> {
        let mut e = Self::default();
        let mut i = 0;
        while let Some(a) = args.get(i) {
            i += 1;
            match a.as_str() {
                "-overwrite_original" | "-P" => continue,
                "-charset" => {
                    i += 1;
                    continue;
                }
                "-all=" => {
                    // Together with what is to be kept, always the same.
                    let keep = ["-tagsFromFile", "@", "-Orientation", "-ICC_Profile", "-ColorSpaceTags"];
                    if args.get(i..i + keep.len())? != keep || args.len() != i + keep.len() {
                        return None;
                    }
                    e.strip = true;
                    return Some(e);
                }
                _ => {}
            }
            let (tag, v) = a.strip_prefix('-')?.split_once('=')?;
            let (tag, add) = tag.strip_suffix('+').map_or((tag, false), |t| (t, true));
            let (group, name) = tag.split_once(':')?;
            if !e.one(group, name, v, add)? {
                return None;
            }
        }
        Some(e)
    }

    fn one(&mut self, group: &str, name: &str, v: &str, add: bool) -> Option<bool> {
        let text = || (!v.is_empty()).then(|| v.to_string());
        let list = || (!v.is_empty()).then(|| vec![v.to_string()]);
        let prefix = match group.to_ascii_lowercase().as_str() {
            "gps" if name == "all" && v.is_empty() => {
                self.drop.push(Dir::Gps);
                return Some(true);
            }
            "ifd1" if name == "all" && v.is_empty() => {
                self.drop.push(Dir::Thumb);
                return Some(true);
            }
            "file" if name == "Comment" => {
                self.comment = Some(v.into());
                return Some(true);
            }
            "iptc" if v.is_empty() => {
                self.iptc_drop.push(match name {
                    "City" => 90,
                    "Sub-location" => 92,
                    "Province-State" => 95,
                    "Country-PrimaryLocationCode" => 100,
                    "Country-PrimaryLocationName" => 101,
                    _ => return None,
                });
                return Some(true);
            }
            // Only videos have these.
            "keys" | "userdata" if name == "GPSCoordinates" => {
                let place = match v {
                    "" => None,
                    _ => {
                        let (a, b) = v.split_once(", ")?;
                        let ok = |s: &str, most: f64| s.parse::<f64>().ok().filter(|d| d.abs() <= most);
                        Some((ok(a, 90.0)?, ok(b, 180.0)?))
                    }
                };
                // Both places say the same, or it is something we do not know.
                if self.video_place.is_some_and(|p| p != place) {
                    return None;
                }
                self.video_place = Some(place);
                return Some(true);
            }
            "exif" | "exififd" => return self.exif_one(name, v).map(|()| true),
            "xmp-dc" => "dc",
            "xmp-xmp" => "xmp",
            "xmp-exif" => "exif",
            "xmp-photoshop" => "photoshop",
            "xmp-iptccore" => "Iptc4xmpCore",
            "xmp-iptcext" => "Iptc4xmpExt",
            "xmp-microsoft" => "MicrosoftPhoto",
            "xmp-mwg-rs" => "mwg-rs",
            "xmp-mp" => "MP",
            _ => return None,
        };
        if v.is_empty() && !add {
            let start = match (prefix, name) {
                ("mwg-rs" | "MP", "all") => String::new(),
                ("MicrosoftPhoto", "RatingPercent") => "Rating".into(),
                (_, n) if n.ends_with('*') => n.trim_end_matches('*').into(),
                (_, "all") => return None,
                (p, n) => {
                    self.xmp.push((p, real(p, n), None));
                    return Some(true);
                }
            };
            self.xmp_drop.push((prefix, start));
            return Some(true);
        }
        let val = match (prefix, name) {
            ("dc", "Title" | "Description" | "Rights") => Val::Lang(text()?),
            ("dc", "Creator") => Val::Seq(list()?),
            // One word each; together they replace the old list.
            ("dc", "Subject") if !add => {
                if let Some((.., Some(Val::Bag(l)))) = self.xmp.iter_mut().find(|x| x.1 == "subject") {
                    l.push(v.into());
                    return Some(true);
                }
                Val::Bag(list()?)
            }
            ("dc", "Subject") | ("Iptc4xmpExt", "PersonInImage") if add => {
                self.xmp_add.push((prefix, real(prefix, name), v.into()));
                return Some(true);
            }
            ("exif", "DateTimeOriginal") => {
                let (d, t) = v.split_once(' ')?;
                Val::Text(format!("{}T{t}", d.replace(':', "-")))
            }
            ("xmp", "Rating") | ("photoshop", "City" | "State" | "Country") | ("Iptc4xmpCore", "CountryCode") => {
                Val::Text(text()?)
            }
            ("mwg-rs", "RegionAppliedToDimensions") => {
                let f = fields(v)?;
                let n = |k: &str| f.iter().find(|x| x.0 == k)?.1.parse().ok();
                self.region_size = Some((n("W")?, n("H")?));
                return Some(true);
            }
            ("mwg-rs", "RegionList") if add => {
                let f = fields(v)?;
                let get = |f: &[(String, String)], k: &str| f.iter().find(|x| x.0 == k).map(|x| x.1.clone());
                let a = fields(&get(&f, "Area")?)?;
                let n = |k: &str| get(&a, k)?.parse::<f64>().ok();
                let area = Some([n("X")?, n("Y")?, n("W")?, n("H")?]);
                self.regions.push(Region { name: get(&f, "Name")?, area });
                return Some(true);
            }
            _ => return None,
        };
        if add {
            return None;
        }
        self.xmp.push((prefix, real(prefix, name), Some(val)));
        Some(true)
    }

    fn exif_one(&mut self, name: &str, v: &str) -> Option<()> {
        let (dir, tag) = match name {
            "ImageDescription" => (Dir::Main, 0x010E),
            "Artist" => (Dir::Main, 0x013B),
            "Copyright" => (Dir::Main, 0x8298),
            "Rating" => (Dir::Main, 0x4746),
            "RatingPercent" => (Dir::Main, 0x4749),
            "XPTitle" => (Dir::Main, 0x9C9B),
            "XPKeywords" => (Dir::Main, 0x9C9E),
            "DateTimeOriginal" => (Dir::Exif, 0x9003),
            "CreateDate" => (Dir::Exif, 0x9004),
            "ExifImageWidth" => (Dir::Exif, 0xA002),
            "ExifImageHeight" => (Dir::Exif, 0xA003),
            "GPSLatitudeRef" => (Dir::Gps, 1),
            "GPSLatitude" => (Dir::Gps, 2),
            "GPSLongitudeRef" => (Dir::Gps, 3),
            "GPSLongitude" => (Dir::Gps, 4),
            _ => return None,
        };
        let value = match name {
            _ if v.is_empty() => None,
            "Rating" | "RatingPercent" => Some(Value::Short(v.parse().ok()?)),
            "ExifImageWidth" | "ExifImageHeight" => {
                let n: u32 = v.parse().ok()?;
                Some(u16::try_from(n).map_or(Value::Long(n), Value::Short))
            }
            "XPTitle" | "XPKeywords" => {
                Some(Value::Bytes(v.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()))
            }
            "GPSLatitude" | "GPSLongitude" => {
                let d: f64 = v.parse().ok().filter(|d| (0.0..=180.0).contains(d))?;
                // Degrees, minutes, and seconds in steps of 1/10 000 (3 millimetres).
                let n = (d * 36_000_000.0).round() as u64;
                let (deg, min, sec) = (n / 36_000_000, n / 600_000 % 60, n % 600_000);
                Some(Value::Rationals(vec![(deg as u32, 1), (min as u32, 1), (sec as u32, 10_000)]))
            }
            _ => Some(Value::Text(v.into())),
        };
        self.exif.insert((dir, tag), value);
        Some(())
    }
}

/// How the name is written in the photo.
fn real(prefix: &str, name: &str) -> String {
    if prefix == "dc" { name.to_lowercase() } else { name.into() }
}

/// `{A=1,B={C=2},D=text with |, in it}`
fn fields(s: &str) -> Option<Vec<(String, String)>> {
    let s = s.strip_prefix('{')?.strip_suffix('}')?;
    let mut out = Vec::new();
    let mut it = s.chars();
    let (mut key, mut val, mut in_val, mut depth) = (String::new(), String::new(), false, 0);
    loop {
        let c = it.next();
        match c {
            None | Some(',') if depth == 0 => {
                if !in_val {
                    return None;
                }
                out.push((std::mem::take(&mut key), std::mem::take(&mut val)));
                in_val = false;
                if c.is_none() {
                    return Some(out);
                }
            }
            None => return None,
            Some('=') if !in_val => in_val = true,
            Some(c) if !in_val => key.push(c),
            // Inside a part of its own the marks stay for the next round.
            Some('|') if depth == 0 => val.push(it.next()?),
            Some('|') => val.extend(['|', it.next()?]),
            Some(c) => {
                depth += i32::from(c == '{') - i32::from(c == '}');
                val.push(c);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(a: &[&str]) -> Option<Edit> {
        Edit::from_args(&a.iter().map(ToString::to_string).collect::<Vec<_>>())
    }

    #[test]
    fn known_words() {
        let e =
            edit(&["-charset", "filename=utf8", "-P", "-EXIF:GPSLatitude=34.920500", "-XMP-dc:Title=a=b", "-GPS:all="])
                .unwrap();
        assert_eq!(e.exif[&(Dir::Gps, 2)], Some(Value::Rationals(vec![(34, 1), (55, 1), (138_000, 10_000)])));
        assert_eq!(e.xmp, [("dc", "title".to_string(), Some(Val::Lang("a=b".into())))]);
        // Adelaide.
        let e = edit(&["-EXIF:GPSLongitude=138.607000"]).unwrap();
        assert_eq!(e.exif[&(Dir::Gps, 4)], Some(Value::Rationals(vec![(138, 1), (36, 1), (252_000, 10_000)])));
        let e = edit(&["-EXIF:GPSLongitude=179.9999999999"]).unwrap();
        assert_eq!(e.exif[&(Dir::Gps, 4)], Some(Value::Rationals(vec![(180, 1), (0, 1), (0, 10_000)])));
    }

    #[test]
    fn unknown_words_give_nothing() {
        for bad in
            ["-XMP-dc:Format=x", "-all=", "file.jpg", "-Keys:GPSCoordinates=1 2", "-Orientation#=6", "-EXIF:Rating=x"]
        {
            assert_eq!(edit(&[bad]), None, "{bad}");
        }
    }

    #[test]
    fn frames() {
        let e = edit(&[
            "-XMP-mwg-rs:RegionAppliedToDimensions={W=40,H=30,Unit=pixel}",
            "-XMP-mwg-rs:RegionList+={Area={X=0.1,Y=0.2,W=0.3,H=0.4,Unit=normalized},Name=Ann|, Bob|} ||x=1,Type=Face}",
        ])
        .unwrap();
        assert_eq!(e.region_size, Some((40, 30)));
        assert_eq!(e.regions, [Region { name: "Ann, Bob} |x=1".into(), area: Some([0.1, 0.2, 0.3, 0.4]) }]);
    }
}
