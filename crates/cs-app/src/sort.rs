//! Sort into year folders: analyse a source folder (read only), plan the copy (month folders, naming,
//! duplicates, what is already in the destination), copy or move with verification, and undo a run. The
//! user's Check decisions are remembered per source folder (`<data>/reviews/<key>.json`) so a long check
//! survives closing ChronoSort. Moved from the Tauri app's `main.rs` + `review.rs` (2026-11-28).

use crate::{Res, err, now_unix};
use cs_model::{Decision, ItemReport, MediaKind, TransferMode};
use cs_plan::{MonthPolicy, Naming, Plan, PlanOptions, Skipped};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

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
}

impl Analysis {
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
    };
    for (n, i) in a.items.iter().enumerate() {
        out.duplicates += usize::from(i.duplicate_of.is_some());
        match &i.decision {
            Decision::Auto { year, .. } => *out.auto_by_year.entry(*year).or_default() += 1,
            Decision::Review { .. } if i.kind != MediaKind::Sidecar => out.review.push(n),
            Decision::Review { .. } => {}
            Decision::Skip { .. } => out.junk += 1,
        }
    }
    out.items = a.items;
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
}

/// Plan the copy. Reads the destination (what is already there); writes nothing.
pub fn make_plan(
    a: &Analysis,
    dest: &Path,
    months: &str,
    naming: &str,
    resolutions: &HashMap<String, i16>,
) -> Res<(Plan, PlanSummary)> {
    let opts = PlanOptions {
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
    cs_exec::execute(source, dest, plan, &opts).map_err(err)
}

/// Undo the last run into `dest` (copies changed since are kept).
pub fn undo(dest: &Path) -> Res<cs_exec::UndoReport> {
    cs_exec::undo(dest, None).map_err(err)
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

fn review_file(data: &Path, source: &Path) -> PathBuf {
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
        let (plan, s) = make_plan(&a, dst.path(), "ask", "keep", &res).unwrap();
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
