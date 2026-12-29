//! ChronoSort on a stick gets another drive letter on another PC. Paths it remembers on its own drive (favourites,
//! the last folder, music, tagged files, linked models, Check decisions) follow it: `F:\Photos` becomes `H:\Photos`
//! when ChronoSort itself moved from F: to H:, the old path is gone and the new one is there. Anything else stays.

use crate::{Res, err};
use std::path::{Component, Path, PathBuf, Prefix};

/// The drive letter of a path (`None` for network paths and on other systems).
fn letter(p: &Path) -> Option<char> {
    match p.components().next()? {
        Component::Prefix(x) => match x.kind() {
            Prefix::Disk(d) | Prefix::VerbatimDisk(d) => Some((d as char).to_ascii_uppercase()),
            _ => None,
        },
        _ => None,
    }
}

type Exists<'a> = &'a dyn Fn(&Path) -> bool;

/// `s` on the new drive, if it is a full path on the old one, gone there and present here.
fn moved(s: &str, from: char, to: char, exists: Exists) -> Option<String> {
    let mut c = s.chars();
    let d = c.next()?;
    let rest = c.as_str();
    if !d.eq_ignore_ascii_case(&from) || !(rest.starts_with(":\\") || rest.starts_with(":/")) {
        return None;
    }
    let to = if d.is_ascii_lowercase() { to.to_ascii_lowercase() } else { to };
    let new = format!("{to}{rest}");
    (!exists(Path::new(s)) && exists(Path::new(&new))).then_some(new)
}

fn walk(v: &mut serde_json::Value, from: char, to: char, exists: Exists) -> bool {
    use serde_json::Value::*;
    match v {
        String(s) => match moved(s, from, to, exists) {
            Some(n) => {
                *s = n;
                true
            }
            None => false,
        },
        Array(a) => a.iter_mut().fold(false, |c, x| walk(x, from, to, exists) | c),
        Object(o) => o.values_mut().fold(false, |c, x| walk(x, from, to, exists) | c),
        _ => false,
    }
}

/// A new file, then swapped in, so a crash never leaves half a list.
fn write(f: &Path, bytes: &[u8]) -> Res<()> {
    let tmp = f.with_extension("json.tmp");
    std::fs::write(&tmp, bytes).map_err(err)?;
    std::fs::rename(&tmp, f).map_err(err)
}

fn json_files(dir: &Path) -> Vec<PathBuf> {
    let rd = std::fs::read_dir(dir).into_iter().flatten().flatten();
    rd.map(|e| e.path()).filter(|p| p.is_file() && p.extension().is_some_and(|x| x == "json")).collect()
}

fn follow(data: &Path, from: char, to: char, exists: Exists) -> Res<()> {
    let mut files = json_files(&data.join("settings"));
    files.extend([data.join("tagged.json"), data.join("models.json")]);
    files.extend(json_files(&data.join("moving"))); // folders where a sort was interrupted, see `tagmove`
    for f in files {
        let Ok(bytes) = std::fs::read(&f) else { continue };
        let Ok(mut v) = serde_json::from_slice::<serde_json::Value>(&bytes) else { continue };
        if walk(&mut v, from, to, exists) {
            write(&f, &serde_json::to_vec_pretty(&v).map_err(err)?)?;
        }
    }
    // Check decisions are filed under their source folder's name.
    for f in json_files(&data.join("reviews")) {
        let Ok(bytes) = std::fs::read(&f) else { continue };
        let Ok(mut v) = serde_json::from_slice::<serde_json::Value>(&bytes) else { continue };
        let Some(new) = v["source"].as_str().and_then(|s| moved(s, from, to, exists)) else { continue };
        let dst = crate::sort::review_file(data, Path::new(&new));
        if !dst.exists() {
            v["source"] = new.into();
            write(&dst, &serde_json::to_vec(&v).map_err(err)?)?;
            let _ = std::fs::remove_file(&f);
        }
    }
    Ok(())
}

/// Call once at the start, before anything is read from the data folder.
pub fn follow_drive(data: &Path) -> Res<()> {
    let Some(now) = letter(data) else { return Ok(()) };
    let f = data.join("drive.txt");
    let last = std::fs::read_to_string(&f).ok().and_then(|s| s.trim().chars().next());
    if last == Some(now) {
        return Ok(());
    }
    if let Some(last) = last.filter(|c| c.is_ascii_alphabetic()) {
        follow(data, last, now, &|p| p.exists())?;
    }
    std::fs::write(&f, now.to_string()).map_err(err)
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn remembered_paths_follow_the_stick() {
        let d = tempfile::tempdir().unwrap();
        let data = d.path();
        std::fs::create_dir_all(data.join("settings")).unwrap();
        std::fs::create_dir_all(data.join("reviews")).unwrap();
        // F: is now another disk that still has "Shared"; H: has the photos.
        let exists = |p: &Path| {
            let s = p.to_string_lossy().to_lowercase();
            s.starts_with("h:\\photos") || s == "f:\\shared"
        };
        std::fs::write(
            data.join("settings/browser.json"),
            r#"{"favs":["F:\\Photos","F:\\Gone","F:\\Shared","C:\\Users"],"last_folder":"F:\\Photos\\2005","view":"F:"}"#,
        )
        .unwrap();
        std::fs::write(data.join("tagged.json"), r#"["f:\\photos\\a.jpg","\\\\nas\\b.jpg"]"#).unwrap();
        let old = crate::sort::review_file(data, Path::new("F:\\Photos"));
        std::fs::write(&old, r#"{"source":"F:\\Photos","saved_at":1,"years":{}}"#).unwrap();
        follow(data, 'F', 'H', &exists).unwrap();
        let v: serde_json::Value =
            serde_json::from_slice(&std::fs::read(data.join("settings/browser.json")).unwrap()).unwrap();
        assert_eq!(v["favs"], serde_json::json!(["H:\\Photos", "F:\\Gone", "F:\\Shared", "C:\\Users"]));
        assert_eq!(v["last_folder"], "H:\\Photos\\2005");
        assert_eq!(v["view"], "F:");
        let t = std::fs::read_to_string(data.join("tagged.json")).unwrap();
        assert!(t.contains("h:\\\\photos\\\\a.jpg") && t.contains("nas"));
        assert!(!old.exists() && crate::sort::review_file(data, Path::new("H:\\Photos")).is_file());
    }

    #[test]
    fn the_drive_is_remembered() {
        let d = tempfile::tempdir().unwrap();
        follow_drive(d.path()).unwrap();
        let s = std::fs::read_to_string(d.path().join("drive.txt")).unwrap();
        assert_eq!(s.chars().next(), letter(d.path()));
    }
}
