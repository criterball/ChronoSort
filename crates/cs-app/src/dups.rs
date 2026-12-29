//! Find duplicates: identical files (byte for byte) in one or more folders, and if wanted near-duplicates (the
//! same photo resized or saved again, compared through the thumbnail cache). Then move the extra copies to a
//! "duplicates" folder (undoable), put them in the Recycle Bin, or only save a list. Moved from the Tauri
//! app's `main.rs` (2026-11-28).

use crate::{Res, err};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub use cs_core::dup::{DupFile, DupGroup, DupScan};
pub use cs_exec::DupReport;

/// Look for duplicates. Only reads files (and fills the thumbnail cache for near-duplicates).
pub fn find(
    roots: &[PathBuf],
    include_all: bool,
    similar: bool,
    thumb_cache: &Path,
    progress: &(dyn Fn(usize, usize) + Sync),
) -> Res<DupScan> {
    let roots: Vec<PathBuf> = roots.iter().filter(|r| !r.as_os_str().is_empty()).cloned().collect();
    if roots.is_empty() {
        return Err("choose at least one folder".into());
    }
    let cache = cs_thumb::Cache::new(thumb_cache);
    // Near-duplicates: look at each photo through its thumbnail (upright, HEIC / RAW previews included).
    let look = |f: &DupFile, _hash: &str| -> Option<cs_core::dup::Look> {
        let fmt = cs_scan::Format::from_name(&f.format);
        let meta = std::fs::metadata(&f.abs).ok()?;
        let thumb = cache.get_sized(&crate::thumb_key(&f.abs, &meta), &f.abs, fmt, cs_thumb::DEFAULT_SIZE).ok()?;
        let g = image::open(thumb).ok()?.to_luma8();
        let (w, h) = g.dimensions();
        Some(cs_core::dup::Look { gray: cs_core::dup::Gray { w, h, px: g.into_raw() }, pixels: image_size(&f.abs) })
    };
    cs_core::dup::find_duplicates_ext(&roots, include_all, similar.then_some(&look as cs_core::dup::LookFn), progress)
        .map_err(err)
}

pub fn image_size(p: &Path) -> Option<(u32, u32)> {
    image::ImageReader::open(p).ok()?.with_guessed_format().ok()?.into_dimensions().ok()
}

/// Where the extra copies should go.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    MoveTo(PathBuf),
    Trash,
}

/// Act on the groups listed in `keep` (group hash -> index of the copy to keep). `journal` is where the
/// Recycle Bin run is recorded (a move is recorded in its target folder).
pub fn resolve(scan: &DupScan, keep: &HashMap<String, usize>, action: &Action, journal: &Path) -> Res<DupReport> {
    let mut actions = Vec::new();
    for g in scan.groups.iter().filter(|g| keep.contains_key(&g.hash)) {
        let k = keep[&g.hash];
        let kept = g.files.get(k).ok_or("invalid choice")?;
        // Identical sets share one hash; near-duplicates each have their own.
        let hash_of = |f: &DupFile| -> Res<String> {
            if g.similar {
                f.hash.clone().ok_or_else(|| "a file was not read completely".to_string())
            } else {
                Ok(g.hash.clone())
            }
        };
        let keep_hash = hash_of(kept)?;
        let extras = g
            .files
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != k)
            .map(|(_, f)| {
                // Keep the folder structure under a folder named after the checked folder.
                let root_name = scan.roots[f.root].file_name().map(|n| n.to_string_lossy().into_owned());
                Ok((f.abs.clone(), format!("{}/{}", root_name.unwrap_or_else(|| "folder".into()), f.rel), hash_of(f)?))
            })
            .collect::<Res<Vec<_>>>()?;
        actions.push(cs_exec::DupAction { keep: kept.abs.clone(), hash: keep_hash, extras });
    }
    let mode = match action {
        Action::MoveTo(t) if !t.as_os_str().is_empty() => cs_exec::DupMode::MoveTo(t.clone()),
        Action::Trash => cs_exec::DupMode::Trash,
        _ => return Err("choose where to put the extra copies".into()),
    };
    // "Recycle Bin" must never turn into a permanent delete: on Windows a drive whose bin is switched off (or a
    // USB stick) deletes for good.
    if matches!(mode, cs_exec::DupMode::Trash) {
        for a in &actions {
            for (p, _, _) in &a.extras {
                let b = cs_platform::recycle_bin(p);
                if !b.available {
                    return Err(format!(
                        "{} So the extra copies cannot go to the Recycle Bin. Choose “Move them to a folder” instead.",
                        b.reason.unwrap_or_default()
                    ));
                }
            }
        }
    }
    let journal_dir = match &mode {
        cs_exec::DupMode::MoveTo(d) => d.clone(),
        cs_exec::DupMode::Trash => journal.to_path_buf(),
    };
    let go = || cs_exec::resolve_duplicates(&actions, &mode, &scan.roots, &journal_dir, cs_exec::os_trash).map_err(err);
    crate::tagmove::guarded(&journal_dir, go, |r| &r.relocated)
}

/// Put the moved copies back (the last move into `target`).
pub fn undo(target: &Path) -> Res<cs_exec::UndoReport> {
    crate::tagmove::guarded(target, || cs_exec::undo(target, None).map_err(err), |r| &r.moved)
}

/// The list as a CSV file (opens in Excel).
pub fn save_csv(scan: &DupScan, path: &Path) -> Res<()> {
    cs_core::dup::write_csv(scan, path).map_err(err)
}

/// Why the Recycle Bin cannot be used for these folders (None: it can).
pub fn bin_problem(folders: &[PathBuf]) -> Option<String> {
    folders.iter().find_map(|f| {
        let b = cs_platform::recycle_bin(f);
        (!b.available).then(|| b.reason.unwrap_or_else(|| "this drive has no Recycle Bin".into()))
    })
}

/// "<first folder> duplicates" beside the first folder.
pub fn default_target(folders: &[PathBuf]) -> PathBuf {
    let Some(f) = folders.first() else { return PathBuf::new() };
    let name = f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "folder".into());
    f.parent().unwrap_or(f).join(format!("{name} duplicates"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_move_and_undo() {
        let root = tempfile::tempdir().unwrap();
        let a = root.path().join("photos");
        std::fs::create_dir_all(a.join("sub")).unwrap();
        std::fs::write(a.join("one.jpg"), b"\xff\xd8\xff\xe0 same bytes").unwrap();
        std::fs::write(a.join("sub").join("one copy.jpg"), b"\xff\xd8\xff\xe0 same bytes").unwrap();
        std::fs::write(a.join("other.jpg"), b"\xff\xd8\xff\xe0 other").unwrap();
        let cache = root.path().join("cache");
        let scan = find(std::slice::from_ref(&a), false, false, &cache, &|_, _| {}).unwrap();
        assert_eq!(scan.groups.len(), 1);
        let g = &scan.groups[0];
        let keep: HashMap<String, usize> = [(g.hash.clone(), g.keep)].into();
        let target = default_target(std::slice::from_ref(&a));
        assert!(target.ends_with("photos duplicates"));
        let rep = resolve(&scan, &keep, &Action::MoveTo(target.clone()), root.path()).unwrap();
        assert_eq!(rep.moved, 1);
        let left = [a.join("one.jpg"), a.join("sub").join("one copy.jpg")].iter().filter(|p| p.is_file()).count();
        assert_eq!(left, 1, "exactly one copy stays");
        let csv = root.path().join("d.csv");
        save_csv(&scan, &csv).unwrap();
        assert!(std::fs::read_to_string(&csv).unwrap().contains("one"));
        let u = undo(&target).unwrap();
        assert_eq!(u.removed + u.restored, 1);
        assert!(a.join("one.jpg").is_file() && a.join("sub").join("one copy.jpg").is_file());
    }
}
