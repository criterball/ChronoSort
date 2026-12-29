//! Sort into year folders: analyse a source folder (read only), plan the copy (month folders, naming,
//! duplicates, what is already in the destination), copy or move with verification, and undo a run. The
//! user's Check decisions are remembered per source folder (`<data>/reviews/<key>.json`) so a long check
//! survives closing ChronoSort. Moved from the Tauri app's `main.rs` + `review.rs` (2026-11-28).

use crate::{Res, err, now_unix};
use cs_model::{Decision, ItemReport, MediaKind, TransferMode};
use cs_plan::{MonthPolicy, Naming, Place, Plan, PlanOptions, Skipped};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub use cs_exec::move_problem;

/// The analysed source folder.
#[derive(Clone, Debug)]
pub struct Analysis {
    pub source: PathBuf,
    pub items: Vec<ItemReport>,
    pub total: usize,
    pub auto_by_year: BTreeMap<i16, usize>,
    /// Indexes into `items` of the files that need the user (no sidecars).
    pub review: Vec<usize>,
    pub junk: usize,
    pub duplicates: usize,
    pub errors: Vec<String>,
    /// `review` is for sorting in place, see `set_in_place`.
    pub in_place: bool,
}

impl Analysis {
    /// In place, only photos and videos are sorted: nobody is asked for the year of a document.
    pub fn set_in_place(&mut self, on: bool) {
        self.in_place = on;
        let ask = |i: &ItemReport| match i.kind {
            MediaKind::Sidecar => false,
            MediaKind::Unknown => !on,
            _ => true,
        };
        let open = self.items.iter().enumerate();
        self.review =
            open.filter(|(_, i)| matches!(i.decision, Decision::Review { .. }) && ask(i)).map(|(n, _)| n).collect();
    }
    pub fn abs(&self, rel: &str) -> Option<PathBuf> {
        cs_exec::join_rel(&self.source, rel).ok()
    }
    pub fn review_items(&self) -> impl Iterator<Item = &ItemReport> {
        self.review.iter().map(|&i| &self.items[i])
    }
}

/// Read the folder (nothing is written). `progress(done, total)`.
pub fn analyze(source: &Path, progress: &(dyn Fn(usize, usize) + Sync)) -> Res<Analysis> {
    let a = cs_core::analyze_with_progress(source, &cs_core::DatePolicy::new(now_unix()), progress).map_err(err)?;
    let mut out = Analysis {
        source: source.to_path_buf(),
        total: a.items.len(),
        auto_by_year: BTreeMap::new(),
        review: vec![],
        junk: 0,
        duplicates: 0,
        errors: a.errors.iter().map(|(p, e)| format!("{}: {e}", p.display())).collect(),
        items: vec![],
        in_place: false,
    };
    for i in &a.items {
        out.duplicates += usize::from(i.duplicate_of.is_some());
        match &i.decision {
            Decision::Auto { year, .. } => *out.auto_by_year.entry(*year).or_default() += 1,
            Decision::Review { .. } => {}
            Decision::Skip { .. } => out.junk += 1,
        }
    }
    out.items = a.items;
    out.set_in_place(false);
    Ok(out)
}

/// "keep" | "flatten" | "ask" (the default) — what to do with month folders in the source.
pub fn month_policy(s: &str) -> MonthPolicy {
    match s {
        "keep" => MonthPolicy::Keep,
        "flatten" => MonthPolicy::Flatten,
        _ => MonthPolicy::Ask,
    }
}

/// Examples of a naming pattern on the analysed files, or why it is not allowed.
pub fn check_naming(items: &[ItemReport], naming: &str, n: usize) -> Result<Vec<(String, String)>, String> {
    let nm = Naming::parse(naming).map_err(err)?;
    Ok(cs_plan::naming_preview(items, &nm, n))
}

#[derive(Clone, Debug)]
pub struct PreviewRow {
    pub src: String,
    pub dst: String,
    pub hash: Option<String>,
    /// The wanted name was taken: "destination" or "this_run".
    pub taken_by: Option<&'static str>,
}

#[derive(Clone, Debug)]
pub struct AlreadyRow {
    pub src: String,
    pub existing: String,
    pub hash: Option<String>,
}

/// The plan as the Final check shows it.
#[derive(Clone, Debug)]
pub struct PlanSummary {
    pub ready: bool,
    pub month_folders: Vec<(String, usize)>,
    pub files: usize,
    pub total_bytes: u64,
    pub per_year: BTreeMap<i16, usize>,
    pub duplicates: usize,
    pub already_in_destination: usize,
    pub unresolved: usize,
    pub junk: usize,
    pub saved_bytes: u64,
    pub renamed: usize,
    /// Renamed ones first, then the rest; at most 500.
    pub sample: Vec<PreviewRow>,
    /// At most 300.
    pub already_there: Vec<AlreadyRow>,
    pub notes: Vec<String>,
    /// Sorting in place: files that are where they belong already.
    pub already_placed: usize,
    /// Sorting in place: files that are no photos or videos and stay.
    pub not_media: usize,
}

/// Plan the copy. Reads the destination (what is already there); writes nothing.
pub fn make_plan(
    a: &Analysis,
    dest: &Path,
    months: &str,
    naming: &str,
    resolutions: &HashMap<String, i16>,
    place: Place,
) -> Res<(Plan, PlanSummary)> {
    let opts = PlanOptions {
        place,
        root_name: a.source.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        months: month_policy(months),
        naming: Naming::parse(naming).map_err(err)?,
        accept_suggested: false,
        resolutions: resolutions.clone(),
    };
    let plan = cs_plan::build(&a.items, dest, &opts).map_err(err)?;
    let count = |f: fn(&Skipped) -> bool| plan.skipped.iter().filter(|x| f(x)).count();
    let mut per_year = BTreeMap::new();
    for f in &plan.files {
        *per_year.entry(f.year).or_default() += 1;
    }
    let hash_of: HashMap<&str, &Option<String>> = a.items.iter().map(|i| (i.rel_path.as_str(), &i.hash)).collect();
    let s = PlanSummary {
        ready: plan.ready(),
        month_folders: plan.month_question.as_ref().map(|q| q.folders.clone()).unwrap_or_default(),
        files: plan.files.len(),
        total_bytes: plan.total_bytes,
        per_year,
        duplicates: count(|x| matches!(x, Skipped::Duplicate { .. })),
        already_in_destination: count(|x| matches!(x, Skipped::AlreadyInDestination { .. })),
        unresolved: count(|x| matches!(x, Skipped::Unresolved { .. })),
        junk: count(|x| matches!(x, Skipped::Junk { .. })),
        saved_bytes: plan.bytes_saved_by_dedup(&a.items),
        renamed: plan.files.iter().filter(|f| f.dst_rel.rsplit('/').next() != f.src_rel.rsplit('/').next()).count(),
        sample: plan
            .files
            .iter()
            .filter(|f| f.name_taken_by.is_some())
            .chain(plan.files.iter().filter(|f| f.name_taken_by.is_none()))
            .take(500)
            .map(|f| PreviewRow {
                src: f.src_rel.clone(),
                dst: f.dst_rel.clone(),
                hash: f.hash.clone(),
                taken_by: f.name_taken_by,
            })
            .collect(),
        already_there: plan
            .skipped
            .iter()
            .filter_map(|x| match x {
                Skipped::AlreadyInDestination { src_rel, existing } => Some(AlreadyRow {
                    src: src_rel.clone(),
                    existing: existing.clone(),
                    hash: hash_of.get(src_rel.as_str()).and_then(|h| (*h).clone()),
                }),
                _ => None,
            })
            .take(300)
            .collect(),
        notes: plan.notes.clone(),
        already_placed: plan.already_placed,
        not_media: count(|x| matches!(x, Skipped::NotMedia { .. })),
    };
    Ok((plan, s))
}

/// Copy (or move: copy, verify, then the original to the Recycle Bin). `progress(done, total, bytes)`.
pub fn run(
    source: &Path,
    dest: &Path,
    plan: &Plan,
    mode: TransferMode,
    threads: usize,
    progress: cs_exec::ProgressFn,
) -> Res<cs_exec::ExecReport> {
    let opts =
        cs_exec::ExecOptions { mode, threads: threads.clamp(1, 32), progress: Some(progress), ..Default::default() };
    let go = || cs_exec::execute(source, dest, plan, &opts).map_err(err);
    if mode == TransferMode::Copy { go() } else { crate::tagmove::guarded(dest, go, |r| &r.moved) }
}

/// Sort in place: the files are only renamed inside their folder.
pub fn run_in_place(
    root: &Path,
    plan: &Plan,
    remove_empty: bool,
    progress: cs_exec::ProgressFn,
) -> Res<cs_exec::ExecReport> {
    if let Some(p) = in_place_problem(root) {
        return Err(p);
    }
    let opts = cs_exec::ExecOptions { progress: Some(progress), ..Default::default() };
    let go = || cs_exec::execute_in_place(root, plan, &opts, remove_empty).map_err(err);
    crate::tagmove::guarded(root, go, |r| &r.moved)
}

/// Files the last in-place sorting of this folder renamed, when it can still be undone.
pub fn undoable_in_place(root: &Path) -> usize {
    cs_exec::undoable_in_place(root).unwrap_or(0)
}

/// Folders whose pictures belong to Windows or to programs must not be sorted in place.
pub fn in_place_problem(root: &Path) -> Option<String> {
    let n = |p: &Path| p.to_string_lossy().replace('\\', "/").trim_end_matches('/').to_lowercase();
    let r = n(root);
    ["SystemRoot", "ProgramFiles", "ProgramFiles(x86)", "ProgramData", "APPDATA", "LOCALAPPDATA"]
        .iter()
        .filter_map(std::env::var_os)
        .map(|v| n(Path::new(&v)))
        .filter(|v| !v.is_empty())
        .any(|v| r == v || r.starts_with(&format!("{v}/")) || v.starts_with(&format!("{r}/")))
        .then(|| {
            "This folder has files of Windows or of programs in it. Please choose a folder with only your photos."
                .to_string()
        })
}

/// Files waiting for a check whose folder tells the year, with nothing in the photo that says otherwise.
pub fn years_from_folders(a: &Analysis) -> Vec<(String, i16)> {
    use cs_model::DateSource::*;
    a.review_items()
        .filter_map(|i| {
            let f = i.evidence.iter().filter(|e| e.source == FolderPath && e.weight >= 0.5);
            let year = f.max_by(|x, y| x.weight.total_cmp(&y.weight))?.date.year;
            let clear = i
                .evidence
                .iter()
                .filter(|e| e.weight > 0.1 && !matches!(e.source, FsModified | FsCreated))
                .all(|e| e.date.year == year);
            clear.then(|| (i.rel_path.clone(), year))
        })
        .collect()
}

/// Undo the last run into `dest` (copies changed since are kept).
pub fn undo(dest: &Path) -> Res<cs_exec::UndoReport> {
    crate::tagmove::guarded(dest, || cs_exec::undo(dest, None).map_err(err), |r| &r.moved)
}

/// A progress function for `run` from a plain closure.
pub fn progress_fn(f: impl Fn(usize, usize, u64) + Send + Sync + 'static) -> cs_exec::ProgressFn {
    Arc::new(f)
}

/// The destination must not be the source or inside it (or the other way round).
pub fn same_or_nested(a: &str, b: &str) -> bool {
    let n = |x: &str| x.replace('\\', "/").trim_end_matches('/').to_lowercase();
    let (x, y) = (n(a), n(b));
    !x.is_empty() && !y.is_empty() && (x == y || x.starts_with(&format!("{y}/")) || y.starts_with(&format!("{x}/")))
}

// ---------------------------------------------------------------- remembered Check decisions

#[derive(Serialize, Deserialize, Default)]
struct Saved {
    source: String,
    saved_at: i64,
    /// rel path -> (year, content hash)
    years: BTreeMap<String, (i16, Option<String>)>,
    /// rel path -> (AI estimate, content hash)
    #[serde(default)]
    ai: BTreeMap<String, (serde_json::Value, Option<String>)>,
}

pub(crate) fn review_file(data: &Path, source: &Path) -> PathBuf {
    let key = source.to_string_lossy().replace('\\', "/").trim_end_matches('/').to_lowercase();
    let h = blake3::hash(key.as_bytes()).to_hex();
    data.join("reviews").join(format!("{}.json", &h[..24]))
}

/// Remember the decisions so far. Every year is saved with the file's content hash and only restored if the
/// file still has that content: a decision never jumps to a different photo that took the same name.
pub fn save_review(
    data: &Path,
    a: &Analysis,
    resolutions: &HashMap<String, i16>,
    ai: &HashMap<String, cs_vision::DateGuess>,
) -> Res<()> {
    let hash: HashMap<&str, &Option<String>> = a.items.iter().map(|i| (i.rel_path.as_str(), &i.hash)).collect();
    let saved = Saved {
        source: a.source.display().to_string(),
        saved_at: now_unix(),
        years: resolutions
            .iter()
            .filter_map(|(r, y)| hash.get(r.as_str()).map(|h| (r.clone(), (*y, (*h).clone()))))
            .collect(),
        ai: ai
            .iter()
            .filter_map(|(r, g)| {
                let v = serde_json::to_value(g).ok()?;
                hash.get(r.as_str()).map(|h| (r.clone(), (v, (*h).clone())))
            })
            .collect(),
    };
    let f = review_file(data, &a.source);
    if saved.years.is_empty() && saved.ai.is_empty() {
        let _ = std::fs::remove_file(&f);
        return Ok(());
    }
    std::fs::create_dir_all(f.parent().ok_or("no folder")?).map_err(err)?;
    let tmp = f.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec(&saved).map_err(err)?).map_err(err)?;
    std::fs::rename(&tmp, &f).map_err(err)
}

#[derive(Default, Debug)]
pub struct Restored {
    pub resolutions: HashMap<String, i16>,
    pub ai: HashMap<String, cs_vision::DateGuess>,
    /// Saved decisions that no longer fit (file gone or changed).
    pub dropped: usize,
    pub saved_at: Option<i64>,
}

/// Earlier decisions for this analysed folder.
pub fn load_review(data: &Path, a: &Analysis) -> Restored {
    let Ok(bytes) = std::fs::read(review_file(data, &a.source)) else { return Restored::default() };
    let Ok(saved) = serde_json::from_slice::<Saved>(&bytes) else { return Restored::default() };
    let hash: HashMap<&str, &Option<String>> = a.items.iter().map(|i| (i.rel_path.as_str(), &i.hash)).collect();
    let fits = |r: &str, h: &Option<String>| hash.get(r).is_some_and(|now| *now == h && h.is_some());
    let mut out = Restored { saved_at: Some(saved.saved_at), ..Default::default() };
    for (r, (y, h)) in saved.years {
        if fits(&r, &h) {
            out.resolutions.insert(r, y);
        } else {
            out.dropped += 1;
        }
    }
    for (r, (v, h)) in saved.ai {
        if fits(&r, &h)
            && let Ok(g) = serde_json::from_value(v)
        {
            out.ai.insert(r, g);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_folders_are_refused() {
        assert!(same_or_nested("D:\\Photos", "d:/photos/"));
        assert!(same_or_nested("D:\\Photos", "D:\\Photos\\Sorted"));
        assert!(!same_or_nested("D:\\Photos", "D:\\Photos2"));
        assert!(!same_or_nested("", "D:\\x"));
    }

    fn tree(r: &Path) -> BTreeMap<String, (Vec<u8>, std::time::SystemTime)> {
        fn walk(d: &Path, r: &Path, o: &mut BTreeMap<String, (Vec<u8>, std::time::SystemTime)>) {
            for e in std::fs::read_dir(d).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    if e.file_name() != ".chronosort" {
                        walk(&p, r, o);
                    }
                } else {
                    let rel = p.strip_prefix(r).unwrap().to_string_lossy().replace('\\', "/");
                    o.insert(rel, (std::fs::read(&p).unwrap(), e.metadata().unwrap().modified().unwrap()));
                }
            }
        }
        let mut o = BTreeMap::new();
        walk(r, r, &mut o);
        o
    }

    /// The whole way with real files: folders with dates, files without, then back again.
    #[test]
    fn sort_in_place_and_undo() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        let put = |n: &str, c: &[u8]| {
            let p = r.join(n);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, c).unwrap();
        };
        let jpg = |c: String| [b"\xff\xd8\xff\xe0 ", c.as_bytes()].concat();
        for i in 1..=12 {
            put(&format!("2005-07-14 15.30 Beach/IMG_{i}.jpg"), &jpg(format!("beach {i}")));
            put(&format!("20060102 Snow/IMG_{i}.jpg"), &jpg(format!("snow {i}")));
        }
        put("2005-07-14 15.30 Beach/IMG_3.xmp", b"belongs to 3");
        put("2005-07-14 15.30 Beach/ticket.pdf", b"%PDF-1.4 not a photo");
        put("somewhere/IMG_20070304_101010.jpg", &jpg("own date".into()));
        put("somewhere/letter.docx", b"not a photo");
        put("2007/IMG_20070305_101010.jpg", &jpg("in its place".into()));
        let before = tree(r);
        let mut a = analyze(r, &|_, _| {}).unwrap();
        assert!(a.review_items().any(|i| i.rel_path.ends_with("letter.docx")), "copying asks about it");
        a.set_in_place(true);
        let years: HashMap<String, i16> = years_from_folders(&a).into_iter().collect();
        assert_eq!(years.len(), a.review.len(), "{:?}", a.review_items().collect::<Vec<_>>());
        let (plan, s) = make_plan(&a, r, "ask", "folder", &years, Place::YearsHere).unwrap();
        assert!(s.ready && s.already_placed == 1 && s.unresolved == 0 && s.not_media == 2, "{s:?}");
        let rep = run_in_place(r, &plan, true, progress_fn(|_, _, _| {})).unwrap();
        assert!(rep.failed.is_empty() && rep.copied == s.files, "{rep:?}");
        let now = tree(r);
        assert_eq!(now.len(), before.len());
        assert_eq!(now["2005/2005-07-14 15.30 Beach 003.jpg"], before["2005-07-14 15.30 Beach/IMG_3.jpg"]);
        assert_eq!(now["2005/2005-07-14 15.30 Beach 003.xmp"], before["2005-07-14 15.30 Beach/IMG_3.xmp"]);
        assert_eq!(now["2006/20060102 Snow 012.jpg"], before["20060102 Snow/IMG_12.jpg"]);
        assert!(now.contains_key("2007/IMG_20070304_101010.jpg") && now.contains_key("somewhere/letter.docx"));
        assert!(now.contains_key("2005-07-14 15.30 Beach/ticket.pdf"));
        assert!(!r.join("20060102 Snow").exists() && r.join("somewhere").exists() && rep.dirs_removed == 1);
        // Sorting again finds nothing to do.
        let b = analyze(r, &|_, _| {}).unwrap();
        let again: HashMap<String, i16> = years_from_folders(&b).into_iter().collect();
        let (_, s2) = make_plan(&b, r, "ask", "folder", &again, Place::YearsHere).unwrap();
        assert_eq!(s2.files, 0, "{:?}", s2.sample);
        // A photo changed since then goes back too, with its change.
        std::fs::write(r.join("2006/20060102 Snow 001.jpg"), b"edited").unwrap();
        assert_eq!(undoable_in_place(r), rep.copied);
        let u = undo(r).unwrap();
        assert_eq!(undoable_in_place(r), 0);
        assert!(u.failed.is_empty() && u.kept_modified.is_empty() && u.restored == rep.copied, "{u:?}");
        let back = tree(r);
        assert_eq!(back.keys().collect::<Vec<_>>(), before.keys().collect::<Vec<_>>());
        assert!(before.iter().all(|(n, v)| n == "20060102 Snow/IMG_1.jpg" || back[n] == *v));
        assert_eq!(back["20060102 Snow/IMG_1.jpg"].0, b"edited");
        assert!(!r.join("2005").exists() && r.join("2007").exists());
    }

    /// The folder is somewhere else by the time of the undo (a stick with a new drive letter).
    #[test]
    fn undo_in_place_after_the_folder_moved() {
        let d = tempfile::tempdir().unwrap();
        let (old, new) = (d.path().join("old"), d.path().join("new"));
        std::fs::create_dir_all(old.join("x")).unwrap();
        std::fs::write(old.join("x/IMG_20050304_101010.jpg"), b"\xff\xd8\xff\xe0 a").unwrap();
        let a = analyze(&old, &|_, _| {}).unwrap();
        let (plan, _) = make_plan(&a, &old, "ask", "keep", &HashMap::new(), Place::YearsHere).unwrap();
        assert_eq!(run_in_place(&old, &plan, false, progress_fn(|_, _, _| {})).unwrap().copied, 1);
        std::fs::rename(&old, &new).unwrap();
        assert_eq!(undoable_in_place(&new), 1);
        assert_eq!(undo(&new).unwrap().restored, 1);
        assert!(new.join("x/IMG_20050304_101010.jpg").exists() && !old.exists());
    }

    /// One file of a pair cannot go: both stay. A name taken meanwhile is never replaced.
    #[test]
    fn in_place_stays_together() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        for (n, c) in
            [("x/IMG_20050304_101010.jpg", "a"), ("x/IMG_20050304_101010.xmp", "b"), ("x/IMG_20050305_101010.jpg", "c")]
        {
            std::fs::create_dir_all(r.join("x")).unwrap();
            let start: &[u8] = if n.ends_with("jpg") { b"\xff\xd8\xff\xe0 " } else { b"" };
            std::fs::write(r.join(n), [start, c.as_bytes()].concat()).unwrap();
        }
        let a = analyze(r, &|_, _| {}).unwrap();
        let (plan, s) = make_plan(&a, r, "ask", "keep", &HashMap::new(), Place::YearsHere).unwrap();
        assert_eq!(s.files, 3);
        std::fs::create_dir_all(r.join("2005")).unwrap();
        std::fs::write(r.join("2005/IMG_20050304_101010.xmp"), "someone else's").unwrap();
        let rep = run_in_place(r, &plan, true, progress_fn(|_, _, _| {})).unwrap();
        assert_eq!((rep.copied, rep.failed.len(), rep.dirs_removed), (1, 2, 0), "{rep:?}");
        assert!(r.join("x/IMG_20050304_101010.jpg").exists() && r.join("x/IMG_20050304_101010.xmp").exists());
        assert_eq!(std::fs::read(r.join("2005/IMG_20050304_101010.xmp")).unwrap(), b"someone else's");
        assert_eq!(undo(r).unwrap().restored, 1);
        assert!(r.join("x/IMG_20050305_101010.jpg").exists());
    }

    #[test]
    fn not_where_programs_live() {
        for v in ["SystemRoot", "APPDATA", "USERPROFILE"] {
            if let Some(p) = std::env::var_os(v) {
                assert!(in_place_problem(Path::new(&p)).is_some(), "{v}");
            }
        }
        assert!(in_place_problem(Path::new("Q:\\Photos")).is_none());
    }

    #[test]
    fn analyse_plan_copy_undo_and_remember() {
        let src = tempfile::tempdir().unwrap();
        let dst = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        // Two dated by name, one undated, one exact duplicate.
        std::fs::write(src.path().join("IMG_20050304_101010.jpg"), b"\xff\xd8\xff\xe0 a").unwrap();
        std::fs::write(src.path().join("IMG_20060304_101010.jpg"), b"\xff\xd8\xff\xe0 b").unwrap();
        std::fs::write(src.path().join("copy.jpg"), b"\xff\xd8\xff\xe0 a").unwrap();
        std::fs::write(src.path().join("mystery.jpg"), b"\xff\xd8\xff\xe0 c").unwrap();
        let a = analyze(src.path(), &|_, _| {}).unwrap();
        assert_eq!(a.total, 4);
        assert_eq!(a.duplicates, 1);
        // Remember a decision for every file that needs one, read it back.
        let mut res = HashMap::new();
        for it in a.review_items() {
            res.insert(it.rel_path.clone(), 2001);
        }
        save_review(data.path(), &a, &res, &HashMap::new()).unwrap();
        let back = load_review(data.path(), &a);
        assert_eq!(back.resolutions, res);
        let (plan, s) = make_plan(&a, dst.path(), "ask", "keep", &res, Place::Elsewhere).unwrap();
        assert!(s.ready);
        assert_eq!(s.duplicates, 1);
        assert_eq!(s.files, 3);
        let rep = run(src.path(), dst.path(), &plan, TransferMode::Copy, 2, progress_fn(|_, _, _| {})).unwrap();
        assert_eq!(rep.copied, 3);
        assert!(rep.failed.is_empty());
        assert!(src.path().join("mystery.jpg").is_file(), "copy mode never touches the source");
        let u = undo(dst.path()).unwrap();
        assert_eq!(u.removed, 3);
        assert!(check_naming(&a.items, "{year}-{month}-{day}_{original}", 3).is_ok());
        assert!(check_naming(&a.items, "{year}", 3).is_err());
    }
}
