//! The one-time move of an older ChronoSort's files into `ChronoSortData` (2026-11-28, group B).
//!
//! The older desktop app kept its files in the PC's own folders: `%APPDATA%\org.chronosort.app` (AI models and
//! the AI engine, the people library, the model list, the tag list, logs) and `%LOCALAPPDATA%\org.chronosort.app`
//! (thumbnails and its browser profile). ChronoSort now keeps everything beside the program, so this moves the
//! first folder over:
//!
//! * every file is copied through `<name>.part`, its BLAKE3 is taken while reading the original and again from
//!   the copy, and only an identical copy is kept (with the original's modified time, so the model list's
//!   "unchanged since linked" check still holds);
//! * nothing in ChronoSortData is ever overwritten: an identical file is skipped, a different one is kept and
//!   the old one is left where it was (with a note);
//! * the people library is copied as one consistent database (`VACUUM INTO`) and checked (same people); if
//!   ChronoSortData already has people of its own, the old library is kept beside it under another name;
//! * the model list is rewritten to point at the moved files, and the tag lists are merged;
//! * only when everything was copied and checked, and the user asked for it, are the old files deleted.
//!
//! A stopped or failed run changes nothing that is not finished and checked; running it again continues.

use crate::{Res, err};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

const APP_ID: &str = "org.chronosort.app";
/// Files handled on their own (not copied file by file).
const SPECIAL: &[&str] = &["people.db", "people.db-wal", "people.db-shm", "models.json", "tagged.json"];

/// The older app's data folder (`%APPDATA%\org.chronosort.app`) if it exists. Development builds can point it
/// elsewhere with `CHRONOSORT_OLD_DATA` (tests use a copy, never the real folder).
pub fn old_root() -> Option<PathBuf> {
    if cfg!(debug_assertions)
        && let Some(p) = std::env::var_os("CHRONOSORT_OLD_DATA")
    {
        return Some(PathBuf::from(p)).filter(|p| p.is_dir());
    }
    let base = std::env::var_os("APPDATA").filter(|v| !v.is_empty())?;
    Some(PathBuf::from(base).join(APP_ID)).filter(|p| p.is_dir())
}

/// The older app's leftovers that are not moved (thumbnails, its browser profile): `%LOCALAPPDATA%\…`.
pub fn old_local() -> Option<PathBuf> {
    if cfg!(debug_assertions) && std::env::var_os("CHRONOSORT_OLD_DATA").is_some() {
        return std::env::var_os("CHRONOSORT_OLD_LOCAL").map(PathBuf::from).filter(|p| p.is_dir());
    }
    let base = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty())?;
    Some(PathBuf::from(base).join(APP_ID)).filter(|p| p.is_dir())
}

/// What the older folder holds.
#[derive(Clone, Debug, Default)]
pub struct Found {
    pub root: PathBuf,
    /// Plain files to copy: (path relative to the root, size).
    pub files: Vec<(PathBuf, u64)>,
    pub bytes: u64,
    pub people: usize,
    pub has_people_db: bool,
    pub tagged: usize,
    /// Names of the AI packs set up there.
    pub packs: Vec<String>,
    /// Size of the leftovers in the Local folder.
    pub local_bytes: u64,
}

impl Found {
    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && !self.has_people_db && self.tagged == 0 && self.packs.is_empty()
    }
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<(PathBuf, u64)>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let Ok(t) = e.file_type() else { continue };
        if t.is_dir() {
            walk(root, &p, out);
        } else if t.is_file() {
            let rel = p.strip_prefix(root).map(Path::to_path_buf).unwrap_or_default();
            let top_special = rel.components().count() == 1 && SPECIAL.iter().any(|s| rel == Path::new(s));
            // Unfinished downloads (`.part`) move too: they continue from there. Temporary files stay behind.
            let partial = p.extension().is_some_and(|x| x == "tmp");
            if !top_special && !partial {
                out.push((rel, e.metadata().map_or(0, |m| m.len())));
            }
        }
    }
}

/// Look at the older folder (reads only).
pub fn scan(root: &Path) -> Found {
    let mut files = Vec::new();
    walk(root, root, &mut files);
    files.sort();
    let db = root.join("people.db");
    let people =
        if db.is_file() { cs_db::Db::open(&db).ok().and_then(|d| d.people().ok()).map_or(0, |p| p.len()) } else { 0 };
    let packs = cs_ai::Linked::load(&root.join("models.json"))
        .map(|l| {
            let cat = cs_ai::catalogue();
            l.packs
                .keys()
                .map(|id| cat.packs.iter().find(|p| &p.id == id).map_or(id.clone(), |p| p.name.clone()))
                .collect()
        })
        .unwrap_or_default();
    Found {
        root: root.to_path_buf(),
        bytes: files.iter().map(|f| f.1).sum(),
        files,
        people,
        has_people_db: db.is_file(),
        tagged: read_tags(&root.join("tagged.json")).len(),
        packs,
        local_bytes: old_local().map_or(0, |p| crate::portable::dir_size(&p)),
    }
}

fn read_tags(p: &Path) -> Vec<String> {
    std::fs::read(p).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// BLAKE3 of a file (streamed).
fn hash_file(p: &Path) -> std::io::Result<blake3::Hash> {
    let mut f = std::fs::File::open(p)?;
    let mut h = blake3::Hasher::new();
    let mut buf = vec![0u8; 4 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize())
}

/// Copy with a check: BLAKE3 while reading the original, again from the copy; the original's modified time.
fn copy_checked(
    src: &Path,
    dst: &Path,
    done: &mut u64,
    progress: &dyn Fn(u64, &str),
    cancel: &AtomicBool,
) -> Result<(), String> {
    let name = src.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if let Some(p) = dst.parent() {
        std::fs::create_dir_all(p).map_err(err)?;
    }
    let part = dst.with_file_name(format!("{name}.part"));
    let mut r = std::fs::File::open(src).map_err(err)?;
    let mut w = std::fs::File::create(&part).map_err(err)?;
    let mut h = blake3::Hasher::new();
    let mut buf = vec![0u8; 4 << 20];
    loop {
        if cancel.load(Ordering::Relaxed) {
            drop(w);
            let _ = std::fs::remove_file(&part);
            return Err("stopped".into());
        }
        let n = r.read(&mut buf).map_err(err)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        w.write_all(&buf[..n]).map_err(err)?;
        *done += n as u64;
        progress(*done, &name);
    }
    w.sync_all().map_err(err)?;
    drop(w);
    if hash_file(&part).map_err(err)? != h.finalize() {
        let _ = std::fs::remove_file(&part);
        return Err(format!("{name}: the copy did not match the original"));
    }
    if let Ok(t) = std::fs::metadata(src).and_then(|m| m.modified()) {
        let _ = std::fs::File::options().write(true).open(&part).and_then(|f| f.set_modified(t));
    }
    std::fs::rename(&part, dst).map_err(err)
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub copied: usize,
    /// Already in ChronoSortData, identical.
    pub same: usize,
    pub bytes: u64,
    /// Files left where they were (a different file of that name is in ChronoSortData, or it failed).
    pub kept_old: Vec<(String, String)>,
    pub notes: Vec<String>,
    pub stopped: bool,
    /// The older folder was emptied and removed.
    pub removed_old: bool,
    /// Bytes freed in the Local leftovers.
    pub local_freed: u64,
}

/// Move the older folder `old` into `new` (ChronoSortData). `remove_old`: delete the old files once everything
/// is copied and checked; `remove_local`: also delete the older app's thumbnails and browser profile.
/// `progress(done bytes, total bytes, file name)`.
pub fn run(
    old: &Path,
    new: &Path,
    remove_old: bool,
    remove_local: bool,
    progress: &dyn Fn(u64, u64, &str),
    cancel: &AtomicBool,
) -> Res<Report> {
    if new.starts_with(old) || old.starts_with(new) {
        return Err("The two folders are inside each other; nothing was moved.".into());
    }
    let found = scan(old);
    let mut rep = Report::default();
    // What still has to be copied (an identical file already there is not copied again).
    let mut todo: Vec<(PathBuf, u64)> = Vec::new();
    let mut moved: Vec<PathBuf> = Vec::new(); // old files now safely in ChronoSortData
    // (old relative path, where it goes in ChronoSortData)
    let mut renamed: Vec<(PathBuf, PathBuf)> = Vec::new();
    for (rel, len) in &found.files {
        let (src, dst) = (old.join(rel), new.join(rel));
        let same =
            std::fs::metadata(&dst).is_ok_and(|m| m.len() == *len) && hash_file(&src).ok() == hash_file(&dst).ok();
        if same {
            rep.same += 1;
            moved.push(src);
        } else if dst.exists() {
            // A different file of that name is already here: it stays, the old one goes beside it.
            let to = beside_name(rel);
            rep.notes.push(format!(
                "{} was already in ChronoSortData with other contents; the older one was kept as {}.",
                rel.display(),
                to.display()
            ));
            renamed.push((rel.clone(), to.clone()));
            todo.push((rel.clone(), *len));
        } else {
            todo.push((rel.clone(), *len));
        }
    }
    let total: u64 = todo.iter().map(|t| t.1).sum();
    std::fs::create_dir_all(new).map_err(err)?;
    if let Some((rel, len)) = todo.iter().find(|t| crate::too_big_for(new, t.1)) {
        let name = rel.file_name().unwrap_or_default().to_string_lossy();
        return Err(format!("{name} is {:.1} GB. {} Nothing was moved.", *len as f64 / 1e9, crate::USE_EXFAT));
    }
    if let Ok(free) = cs_platform::free_space(new)
        && free < total + (256 << 20)
    {
        return Err(format!(
            "Not enough free space beside ChronoSort: {:.1} GB needed, {:.1} GB free. Nothing was moved.",
            (total + (256 << 20)) as f64 / 1e9,
            free as f64 / 1e9
        ));
    }
    let mut done = 0u64;
    let emit = |d: u64, f: &str| progress(d, total, f);
    for (rel, _) in &todo {
        let src = old.join(rel);
        let to = renamed.iter().find(|r| &r.0 == rel).map_or_else(|| rel.clone(), |r| r.1.clone());
        if new.join(&to).exists() {
            // Kept beside in an earlier run that was stopped: that copy was checked then.
            if hash_file(&src).ok() == hash_file(&new.join(&to)).ok() {
                rep.same += 1;
                moved.push(src);
                continue;
            }
        }
        match copy_checked(&src, &new.join(&to), &mut done, &emit, cancel) {
            Ok(()) => {
                rep.copied += 1;
                rep.bytes += std::fs::metadata(new.join(&to)).map_or(0, |m| m.len());
                moved.push(src);
            }
            Err(e) if e == "stopped" => {
                rep.stopped = true;
                break;
            }
            Err(e) => rep.kept_old.push((rel.display().to_string(), e)),
        }
    }
    if rep.stopped {
        rep.notes.push("Stopped. What was copied and checked is kept; run it again to continue.".into());
        return Ok(rep);
    }

    // The people library: one consistent copy, checked by its list of people.
    let old_db = old.join("people.db");
    let mut people_ok = !old_db.exists();
    if old_db.exists() {
        let new_db = new.join("people.db");
        let new_has = if new_db.exists() { crate::people::list(new).map_or(1, |l| l.len()) } else { 0 };
        let target = if new_has == 0 {
            if new_db.exists() {
                std::fs::rename(&new_db, new.join("people.db.empty-before-move")).map_err(err)?;
            }
            new_db
        } else {
            rep.notes.push(format!(
                "ChronoSortData already has its own people ({new_has}); the older list was kept beside it as \
                 people-from-older-chronosort.db."
            ));
            new.join("people-from-older-chronosort.db")
        };
        let _ = std::fs::remove_file(&target);
        let src = cs_db::Db::open(&old_db).map_err(err)?;
        let before = src.people().map_err(err)?;
        src.conn().execute("VACUUM INTO ?1", [target.to_string_lossy().as_ref()]).map_err(err)?;
        drop(src);
        let after = cs_db::Db::open(&target).and_then(|d| d.people()).map_err(err)?;
        people_ok = before == after;
        if people_ok {
            if before.is_empty() {
                rep.notes.push("The older people list was empty.".into());
            } else {
                rep.notes.push(format!("{} named people were moved and checked.", before.len()));
            }
        } else {
            rep.kept_old.push(("people.db".into(), "the copy did not list the same people".into()));
        }
    }

    // The tag lists: both together.
    let old_tags = read_tags(&old.join("tagged.json"));
    let mut tags_ok = true;
    if !old_tags.is_empty() {
        let mut all = read_tags(&new.join("tagged.json"));
        for t in old_tags {
            if !all.contains(&t) {
                all.push(t);
            }
        }
        tags_ok = serde_json::to_vec(&all)
            .map_err(err)
            .and_then(|b| std::fs::write(new.join("tagged.json"), b).map_err(err))
            .is_ok();
    }

    // The model list: links into the older folder now point at the moved files; ChronoSortData's own links win.
    let old_json = old.join("models.json");
    let mut models_ok = true;
    if old_json.exists() {
        let old_l = cs_ai::Linked::load(&old_json).map_err(err)?;
        let new_json = crate::ai::models_json(new);
        let mut new_l = cs_ai::Linked::load(&new_json).map_err(err)?;
        let cat = cs_ai::catalogue();
        for (pack, roles) in old_l.packs {
            let ready_here =
                cat.packs.iter().find(|p| p.id == pack).is_some_and(|p| new_l.status(p) == cs_ai::PackStatus::Ready);
            if ready_here {
                continue;
            }
            for (role, mut f) in roles {
                if let Ok(rel) = f.path.strip_prefix(old) {
                    f.path = new.join(rel);
                    if !f.path.is_file() {
                        models_ok = false;
                        continue;
                    }
                }
                new_l.packs.entry(pack.clone()).or_default().insert(role, f);
            }
        }
        if new_l.save(&new_json).is_err() {
            models_ok = false;
        }
    }

    crate::ai::bring_runtime(new);

    // Only now, and only if everything is safe in ChronoSortData: the old files go.
    let everything = rep.kept_old.is_empty() && people_ok && tags_ok && models_ok;
    if remove_old && everything {
        for p in &moved {
            let _ = std::fs::remove_file(p);
        }
        for name in SPECIAL {
            let _ = std::fs::remove_file(old.join(name));
        }
        remove_empty_dirs(old);
        rep.removed_old = !old.exists();
        if !rep.removed_old {
            rep.notes.push(format!("Some files were left in {} (they are not ChronoSort's).", old.display()));
        }
    } else if remove_old {
        rep.notes.push("The older files were NOT deleted, because not everything could be moved (see above).".into());
    }
    if remove_local && let Some(local) = old_local() {
        rep.local_freed = crate::portable::dir_size(&local);
        if std::fs::remove_dir_all(&local).is_err() {
            rep.notes.push(format!(
                "{} could not be removed completely (is the older ChronoSort still open?).",
                local.display()
            ));
            rep.local_freed -= crate::portable::dir_size(&local).min(rep.local_freed);
        }
    }
    Ok(rep)
}

/// `logsision-server.log` → `logsision-server.from-older-chronosort.log`.
fn beside_name(rel: &Path) -> PathBuf {
    let stem = rel.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let name = match rel.extension() {
        Some(e) => format!("{stem}.from-older-chronosort.{}", e.to_string_lossy()),
        None => format!("{stem}.from-older-chronosort"),
    };
    rel.with_file_name(name)
}

/// Remove empty folders below `dir` and `dir` itself if it ends up empty.
fn remove_empty_dirs(dir: &Path) {
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                remove_empty_dirs(&e.path());
            }
        }
    }
    let _ = std::fs::remove_dir(dir); // only succeeds when empty
}

#[cfg(test)]
mod tests {
    use super::*;

    fn older(d: &Path) -> PathBuf {
        let old = d.join("old");
        std::fs::create_dir_all(old.join("models/faces-opencv")).unwrap();
        std::fs::create_dir_all(old.join("logs")).unwrap();
        let model = old.join("models/faces-opencv/face_detection_yunet_2023mar.onnx");
        std::fs::write(&model, vec![7u8; 300_000]).unwrap();
        std::fs::write(old.join("models/faces-opencv/half.onnx.part"), b"unfinished").unwrap();
        std::fs::write(old.join("logs/vision-server.log"), b"log").unwrap();
        std::fs::write(old.join("tagged.json"), br#"["d:\\a.jpg","d:\\b.jpg"]"#).unwrap();
        let mut l = cs_ai::Linked::default();
        l.link_verified("faces-opencv", "detector", &model).unwrap();
        l.save(&old.join("models.json")).unwrap();
        let db = crate::people::people_db(&old).unwrap();
        db.add_person("Anna").unwrap();
        db.add_person("Ben").unwrap();
        drop(db);
        old
    }

    #[test]
    fn moves_checks_and_removes_the_old_folder() {
        let d = tempfile::tempdir().unwrap();
        let old = older(d.path());
        let new = d.path().join("ChronoSortData");
        std::fs::create_dir_all(&new).unwrap();
        std::fs::write(new.join("tagged.json"), br#"["d:\\b.jpg","d:\\c.jpg"]"#).unwrap();
        let f = scan(&old);
        assert_eq!((f.files.len(), f.people, f.tagged), (3, 2, 2), "the special files are not listed");
        let r = run(&old, &new, true, false, &|_, _, _| {}, &AtomicBool::new(false)).unwrap();
        assert_eq!(r.copied, 3);
        assert!(new.join("models/faces-opencv/half.onnx.part").is_file(), "an unfinished download moves too");
        assert!(r.kept_old.is_empty(), "{:?}", r.kept_old);
        assert!(r.removed_old);
        assert!(!old.exists());
        assert_eq!(crate::people::list(&new).unwrap().len(), 2);
        assert_eq!(read_tags(&new.join("tagged.json")).len(), 3);
        let l = cs_ai::Linked::load(&crate::ai::models_json(&new)).unwrap();
        let p = &l.packs["faces-opencv"]["detector"].path;
        assert!(p.starts_with(&new) && p.is_file());
        // The moved model still counts as unchanged since it was linked (same size and time).
        let cat = cs_ai::catalogue();
        let pack = cat.packs.iter().find(|p| p.id == "faces-opencv").unwrap();
        assert_ne!(l.status(pack), cs_ai::PackStatus::Changed);
    }

    #[test]
    fn keeps_both_people_lists_and_never_overwrites() {
        let d = tempfile::tempdir().unwrap();
        let old = older(d.path());
        let new = d.path().join("ChronoSortData");
        std::fs::create_dir_all(new.join("logs")).unwrap();
        std::fs::write(new.join("logs/vision-server.log"), b"another log").unwrap();
        crate::people::people_db(&new).unwrap().add_person("Carla").unwrap();
        let r = run(&old, &new, true, false, &|_, _, _| {}, &AtomicBool::new(false)).unwrap();
        assert!(r.kept_old.is_empty(), "{:?}", r.kept_old);
        assert_eq!(std::fs::read(new.join("logs/vision-server.log")).unwrap(), b"another log", "never overwritten");
        assert_eq!(std::fs::read(new.join("logs/vision-server.from-older-chronosort.log")).unwrap(), b"log");
        assert!(r.removed_old, "everything is safe in ChronoSortData, so the old folder goes");
        assert_eq!(crate::people::list(&new).unwrap().len(), 1, "ChronoSortData's own people stay");
        let kept = cs_db::Db::open(&new.join("people-from-older-chronosort.db")).unwrap().people().unwrap();
        assert_eq!(kept.len(), 2);
    }

    #[test]
    fn a_stopped_run_continues_later() {
        let d = tempfile::tempdir().unwrap();
        let old = older(d.path());
        let new = d.path().join("ChronoSortData");
        let stop = AtomicBool::new(true);
        let r = run(&old, &new, true, false, &|_, _, _| {}, &stop).unwrap();
        assert!(r.stopped && old.exists());
        let r = run(&old, &new, true, false, &|_, _, _| {}, &AtomicBool::new(false)).unwrap();
        assert!(r.removed_old, "{r:?}");
    }
}
