//! Tags follow the files ChronoSort itself moves or renames (File browser, batch rename, Sort, Find duplicates, and
//! every Undo of those). The tag list goes by path, so each finished move is noted here, in order, and
//! [`settle`] then changes the paths in the list. Copies do not get the tag of their original.

//!
//! A sort can take an hour. Before it starts, a small note is left in `<data>/moving`. If ChronoSort or the PC stops
//! midway, the next start finds the note, reads in the journal of that folder what was moved, and the tags follow.

use crate::{Res, err};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

type Moves = Vec<(PathBuf, PathBuf)>;

/// Moves that are not in the tag list yet, and the notes that can go once they are.
static OPEN: Mutex<(Moves, Vec<Note>)> = Mutex::new((Vec::new(), Vec::new()));
/// Where ChronoSort keeps its files; without it (command line) there are no notes.
static DATA: Mutex<Option<PathBuf>> = Mutex::new(None);
/// The list was changed by `resume`.
static CHANGED: AtomicBool = AtomicBool::new(false);
static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn open() -> std::sync::MutexGuard<'static, (Moves, Vec<Note>)> {
    OPEN.lock().unwrap_or_else(|e| e.into_inner())
}

/// What is written in a note.
#[derive(Serialize, Deserialize)]
struct Text {
    folder: PathBuf,
    before: cs_exec::Before,
    /// The tag list when it started, to see if it was changed since.
    tags: String,
}

/// A note of something that runs. The file is locked for as long, so another ChronoSort leaves it alone.
struct Note {
    file: PathBuf,
    text: Text,
    _lock: File,
}

impl Note {
    fn write(data: &Path, folder: &Path) -> Res<Option<Note>> {
        let set = crate::rating::tagged_set(data)?;
        if set.is_empty() {
            return Ok(None);
        }
        let text =
            Text { folder: folder.to_path_buf(), before: cs_exec::before(folder).map_err(err)?, tags: print(&set) };
        let dir = data.join("moving");
        std::fs::create_dir_all(&dir).map_err(err)?;
        let name = format!("{}-{}-{}.json", crate::now_unix(), std::process::id(), NEXT.fetch_add(1, SeqCst));
        let file = dir.join(name);
        let mut f = File::create_new(&file).map_err(err)?;
        f.lock().map_err(err)?;
        f.write_all(&serde_json::to_vec(&text).map_err(err)?).map_err(err)?;
        f.sync_all().map_err(err)?;
        Ok(Some(Note { file, text, _lock: f }))
    }
    fn remove(self) {
        let file = self.file.clone();
        drop(self);
        let _ = std::fs::remove_file(file);
    }
}

fn print(set: &BTreeSet<String>) -> String {
    let mut h = blake3::Hasher::new();
    for s in set {
        h.update(s.as_bytes()).update(b"\n");
    }
    h.finalize().to_hex().to_string()
}

/// ChronoSort starts: remember where its files are, and look for notes of an interrupted sort.
pub fn start(data: &Path) {
    let data = data.to_path_buf();
    *DATA.lock().unwrap_or_else(|e| e.into_inner()) = Some(data.clone());
    std::thread::spawn(move || resume(&data));
}

/// Do something that moves files in or into `folder` and keeps a journal there.
pub fn guarded<T>(folder: &Path, go: impl FnOnce() -> Res<T>, moved: impl Fn(&T) -> &Moves) -> Res<T> {
    let data = DATA.lock().unwrap_or_else(|e| e.into_inner()).clone();
    // A note that cannot be written is no reason not to sort.
    let note = data.and_then(|d| Note::write(&d, folder).ok().flatten());
    let r = go();
    let moves = match (&r, &note) {
        (Ok(t), _) => moved(t).clone(),
        // It stopped with an error: some files may have moved already.
        (Err(_), Some(n)) => cs_exec::moves_since(folder, &n.text.before).unwrap_or_default(),
        (Err(_), None) => vec![],
    };
    let mut o = open();
    o.0.extend(moves);
    o.1.extend(note);
    drop(o);
    r
}

/// Tags follow what an interrupted sort moved. Notes of a drive that is not here now wait for it.
fn resume(data: &Path) {
    let files = std::fs::read_dir(data.join("moving")).into_iter().flatten().flatten().map(|e| e.path());
    for file in files.filter(|p| p.extension().is_some_and(|x| x == "json")) {
        let Ok(mut f) = File::options().read(true).write(true).open(&file) else { continue };
        if f.try_lock().is_err() {
            continue; // another ChronoSort is at work there
        }
        let mut b = Vec::new();
        if f.read_to_end(&mut b).is_err() {
            continue;
        }
        if let Ok(t) = serde_json::from_slice::<Text>(&b) {
            if !t.folder.is_dir() {
                continue;
            }
            let Ok(moves) = cs_exec::moves_since(&t.folder, &t.before) else { continue };
            let done = crate::rating::change_tags(data, |set| {
                // The same list as before the sort: none of it is in the list yet. Otherwise some may be, or the user
                // tagged more meanwhile, so look at the files too.
                let fresh = print(set) == t.tags;
                catch_up(set, &moves, |from, to| fresh || (!from.exists() && to.exists()))
            });
            match done {
                Ok(c) => CHANGED.fetch_or(c, SeqCst),
                Err(_) => continue,
            };
        }
        drop(f);
        let _ = std::fs::remove_file(&file);
    }
}

fn catch_up(set: &mut BTreeSet<String>, moves: &Moves, sure: impl Fn(&Path, &Path) -> bool) -> bool {
    let mut changed = false;
    for (from, to) in moves {
        let k = crate::rating::key(from);
        if set.contains(&k) && sure(from, to) {
            set.remove(&k);
            set.insert(crate::rating::key(to));
            changed = true;
        }
    }
    changed
}

/// Something (a file or a whole folder) is now at `to` instead of `from`.
pub fn note(from: &Path, to: &Path) {
    note_all(&[(from.to_path_buf(), to.to_path_buf())]);
}

pub fn note_all(moves: &[(PathBuf, PathBuf)]) {
    open().0.extend_from_slice(moves);
}

/// Bring the tag list up to date with the noted moves. `true` when a tag changed.
pub fn settle(data: &Path) -> Res<bool> {
    let changed = CHANGED.swap(false, SeqCst);
    let (moves, notes) = std::mem::take(&mut *open());
    if moves.is_empty() {
        notes.into_iter().for_each(Note::remove);
        return Ok(changed);
    }
    match crate::rating::change_tags(data, |set| follow(set, &moves)) {
        Ok(c) => {
            notes.into_iter().for_each(Note::remove);
            Ok(c || changed)
        }
        Err(e) => {
            // Not written (a full or locked drive): try again next time, before anything newer.
            let mut o = open();
            o.0.splice(0..0, moves);
            o.1.extend(notes);
            CHANGED.fetch_or(changed, SeqCst);
            Err(e)
        }
    }
}

/// Apply the moves one after the other, so chains and swapped names come out right.
fn follow(set: &mut BTreeSet<String>, moves: &[(PathBuf, PathBuf)]) -> bool {
    let mut changed = false;
    for (from, to) in moves {
        let (from, to) = (crate::rating::key(from), crate::rating::key(to));
        if set.is_empty() || from == to {
            continue;
        }
        let taken = take(set, &from);
        // Nothing was at the new place before, so a tag still listed there belongs to a file that is gone.
        changed |= !take(set, &to).is_empty() || !taken.is_empty();
        set.extend(taken.into_iter().map(|rest| format!("{to}{rest}")));
    }
    changed
}

/// Remove `at` and everything inside it from the list; returns what came after `at` in each path.
fn take(set: &mut BTreeSet<String>, at: &str) -> Vec<String> {
    let inside = format!("{at}{}", std::path::MAIN_SEPARATOR);
    let hit: Vec<String> = set.range(inside.clone()..).take_while(|p| p.starts_with(&inside)).cloned().collect();
    let mut out: Vec<String> = hit.iter().map(|p| p[at.len()..].to_string()).collect();
    for h in &hit {
        set.remove(h);
    }
    if set.remove(at) {
        out.push(String::new());
    }
    out
}

/// Only one test at a time may use the shared list of moves.
#[cfg(test)]
pub fn moves_for_test() -> Moves {
    std::mem::take(&mut open().0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s.replace('/', std::path::MAIN_SEPARATOR_STR))
    }
    fn set(v: &[&str]) -> BTreeSet<String> {
        v.iter().map(|s| crate::rating::key(&p(s))).collect()
    }
    fn go(tags: &[&str], moves: &[(&str, &str)]) -> BTreeSet<String> {
        let mut s = set(tags);
        follow(&mut s, &moves.iter().map(|(a, b)| (p(a), p(b))).collect::<Vec<_>>());
        s
    }

    /// The real thing: rename and move in the browser, sort in place, and Undo of each.
    #[test]
    fn tags_follow_the_tools() {
        use crate::{fileops, rating, sort};
        let _l = fileops::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        moves_for_test();
        let d = tempfile::tempdir().unwrap();
        let (data, home) = (d.path().join("data"), d.path().join("Photos"));
        std::fs::create_dir_all(home.join("trip")).unwrap();
        std::fs::create_dir_all(home.join("other")).unwrap();
        let a = home.join("trip").join("IMG_20050607_101112.jpg");
        std::fs::write(&a, b"\xff\xd8\xff\xe0 a photo").unwrap();
        rating::set_tagged(&data, std::slice::from_ref(&a), true).unwrap();
        let tagged = |p: &Path| rating::is_tagged(&rating::tagged_set(&data).unwrap(), p) && p.is_file();
        assert!(tagged(&a) && !settle(&data).unwrap());
        // Moving the folder moves the tag of the photo in it.
        fileops::transfer_items(&[home.join("trip")], &home.join("other"), fileops::Mode::Move, &mut |_| {}).unwrap();
        let b = home.join("other").join("trip").join("IMG_20050607_101112.jpg");
        assert!(settle(&data).unwrap() && tagged(&b));
        fileops::undo_for_test(fileops::take_last_for_test()).unwrap();
        assert!(settle(&data).unwrap() && tagged(&a));
        let c = fileops::rename(&a, "IMG_20050607_101113.jpg").unwrap();
        settle(&data).unwrap();
        assert!(tagged(&c));
        fileops::undo_for_test(fileops::take_last_for_test()).unwrap();
        settle(&data).unwrap();
        assert!(tagged(&a));
        // Sort in place, and back.
        let mut an = sort::analyze(&home, &|_, _| {}).unwrap();
        an.set_in_place(true);
        let none = Default::default();
        let (plan, sum) = sort::make_plan(&an, &home, "ask", "keep", &none, cs_plan::Place::YearsHere).unwrap();
        let r = sort::run_in_place(&home, &plan, false, sort::progress_fn(|_, _, _| {})).unwrap();
        assert_eq!(r.copied, 1, "{r:?} {sum:?} {:?}", an.items);
        assert!(settle(&data).unwrap() && !tagged(&a));
        assert!(tagged(&home.join("2005").join("IMG_20050607_101112.jpg")));
        sort::undo(&home).unwrap();
        settle(&data).unwrap();
        assert!(tagged(&a));
        // A copy is a new file: it has no tag.
        fileops::transfer_items(std::slice::from_ref(&a), &home.join("other"), fileops::Mode::Copy, &mut |_| {})
            .unwrap();
        fileops::take_last_for_test();
        settle(&data).unwrap();
        assert!(tagged(&a) && !tagged(&home.join("other").join("IMG_20050607_101112.jpg")));
    }

    /// ChronoSort stops in the middle of a sort, of a move to another folder, and of an Undo.
    #[test]
    fn tags_follow_after_a_crash() {
        use crate::{fileops, rating, sort};
        let _l = fileops::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let d = tempfile::tempdir().unwrap();
        let (data, home, other) = (d.path().join("data"), d.path().join("Photos"), d.path().join("Sorted"));
        std::fs::create_dir_all(home.join("trip")).unwrap();
        let old = |i: usize| home.join("trip").join(format!("IMG_2005060{}_101112.jpg", i + 1));
        let placed = |r: &Path, i: usize| r.join("2005").join(format!("IMG_2005060{}_101112.jpg", i + 1));
        for i in 0..4 {
            let mut b = b"\xff\xd8\xff\xe0 ".to_vec();
            b.push(i as u8);
            std::fs::write(old(i), b).unwrap();
        }
        rating::set_tagged(&data, &[old(0), old(1), old(3)], true).unwrap();
        let tagged = |p: &Path| rating::is_tagged(&rating::tagged_set(&data).unwrap(), p) && p.is_file();
        let notes = || std::fs::read_dir(data.join("moving")).unwrap().count();
        // What is left after a crash: the note, without its lock. (Dropping it here only gives up the lock.)
        let crash = |folder: &Path, go: &dyn Fn()| {
            let n = Note::write(&data, folder).unwrap().unwrap();
            go();
            resume(&data);
            assert_eq!(notes(), 1, "locked: whoever is at work there is left alone");
            drop(n);
            resume(&data);
            assert_eq!(notes(), 0);
        };
        let plan = |to: &Path, place| {
            let mut an = sort::analyze(&home, &|_, _| {}).unwrap();
            an.set_in_place(place == cs_plan::Place::YearsHere);
            sort::make_plan(&an, to, "flatten", "keep", &Default::default(), place).unwrap().0
        };
        // In place, stopped after two files; the second is not even in the journal as done.
        let p = plan(&home, cs_plan::Place::YearsHere);
        assert_eq!(p.files.len(), 4);
        crash(&home, &|| {
            let opts = cs_exec::ExecOptions { stop_after: Some(1), ..Default::default() };
            cs_exec::execute_in_place(&home, &p, &opts, false).unwrap();
            let db = cs_exec::open_db(&home).unwrap();
            db.conn().execute("UPDATE journal SET state = 'pending' WHERE id = 2", []).unwrap();
        });
        for i in 0..4 {
            assert_eq!(tagged(&placed(&home, i)), i != 2, "{i}");
        }
        // Undo, stopped before the last file was written down.
        crash(&home, &|| {
            cs_exec::undo(&home, None).unwrap();
            let db = cs_exec::open_db(&home).unwrap();
            db.conn().execute("UPDATE journal SET state = 'done' WHERE id = 1", []).unwrap();
        });
        for i in 0..4 {
            assert_eq!(tagged(&old(i)), i != 2, "{i}");
        }
        // Moved to another folder; the user tags one more photo meanwhile.
        let _ = std::fs::remove_dir_all(home.join(".chronosort"));
        let p = plan(&other, cs_plan::Place::default());
        crash(&other, &|| {
            let opts = cs_exec::ExecOptions {
                mode: cs_model::TransferMode::Move,
                trash: |p| std::fs::remove_file(p),
                ..Default::default()
            };
            assert_eq!(cs_exec::execute(&home, &other, &p, &opts).unwrap().trashed, 4);
            let db = cs_exec::open_db(&other).unwrap();
            db.conn().execute("UPDATE journal SET state = 'done' WHERE id > 1", []).unwrap();
            rating::set_tagged(&data, &[placed(&other, 2)], true).unwrap();
        });
        assert!((0..4).all(|i| tagged(&placed(&other, i))));
        assert!(CHANGED.swap(false, SeqCst));
        // Nothing to do, and a damaged note: gone, and the list stays.
        std::fs::write(data.join("moving").join("x.json"), "{").unwrap();
        let before = rating::tagged_set(&data).unwrap();
        resume(&data);
        assert_eq!((notes(), rating::tagged_set(&data).unwrap()), (0, before));
    }

    #[test]
    fn files_folders_swaps_and_old_tags() {
        assert_eq!(go(&["/a/x.jpg", "/a/y.jpg"], &[("/a/x.jpg", "/b/x.jpg")]), set(&["/b/x.jpg", "/a/y.jpg"]));
        // A folder takes its files along, but not its neighbour with a longer name.
        assert_eq!(
            go(&["/a/1/x.jpg", "/a/1/s/y.jpg", "/a/10/z.jpg"], &[("/a/1", "/b/2")]),
            set(&["/b/2/x.jpg", "/b/2/s/y.jpg", "/a/10/z.jpg"])
        );
        // Swapped names go through temporary ones: only the file that had the tag keeps it.
        let swap = [("/1.jpg", "/t0"), ("/2.jpg", "/t1"), ("/t0", "/2.jpg"), ("/t1", "/1.jpg")];
        assert_eq!(go(&["/1.jpg"], &swap), set(&["/2.jpg"]));
        // An untagged file that takes the place of a deleted tagged one does not get its tag.
        assert_eq!(go(&["/gone.jpg"], &[("/new.jpg", "/gone.jpg")]), set(&[]));
        assert_eq!(go(&["/x.jpg"], &[("/x.jpg", "/y.jpg"), ("/y.jpg", "/x.jpg")]), set(&["/x.jpg"]));
    }
}
