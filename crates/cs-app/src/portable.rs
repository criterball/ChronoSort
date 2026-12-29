//! Take ChronoSort along: put a ready-to-use copy on a USB stick (or any folder) that runs on other Windows PCs
//! without installing anything — the programs, ExifTool, the licences and, if wanted, the AI models / engine
//! and the people the user has named. ChronoSort always keeps its files in `ChronoSortData` beside the program,
//! so the copy is complete by itself. Moved from the Tauri app's `portable.rs` (2026-11-28).

use crate::{Res, err};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

pub const DATA_DIR: &str = "ChronoSortData";

/// Files that make up the program (copied when present next to the running program).
const PROGRAM_FILES: &[&str] =
    &["ChronoSortNative.exe", "ChronoSort.exe", "chronosort-cli.exe", "README.txt", "LICENSE"];
/// Folders of the program (copied whole).
const PROGRAM_DIRS: &[&str] = &["exiftool", "licenses"];

fn same_dir(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

pub fn dir_size(p: &Path) -> u64 {
    let Ok(rd) = std::fs::read_dir(p) else { return 0 };
    rd.flatten()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => dir_size(&e.path()),
            Ok(t) if t.is_file() => e.metadata().map_or(0, |m| m.len()),
            _ => 0,
        })
        .sum()
}

#[derive(Clone, Debug, Default)]
pub struct Info {
    /// AI models and engine kept in ChronoSortData.
    pub models_bytes: u64,
    /// People named.
    pub people: usize,
}

pub fn info(data: &Path) -> Info {
    let people = if data.join("people.db").is_file() {
        cs_db::Db::open(&data.join("people.db")).ok().and_then(|db| db.people().ok()).map_or(0, |p| p.len())
    } else {
        0
    };
    Info { models_bytes: dir_size(&data.join("models")) + dir_size(&data.join("tools")), people }
}

#[derive(Clone, Debug)]
pub struct Report {
    pub folder: PathBuf,
    pub files: usize,
    pub bytes: u64,
    pub notes: Vec<String>,
}

fn walk(root: &Path, base: &Path, prefix: &Path, out: &mut Vec<(PathBuf, PathBuf)>, skip_parts: bool) -> Res<()> {
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            match e.file_type() {
                Ok(t) if t.is_dir() => stack.push(p),
                // Unfinished downloads stay behind.
                Ok(t) if t.is_file() && !(skip_parts && p.extension().is_some_and(|x| x == "part")) => {
                    let rel = p.strip_prefix(base).map_err(err)?;
                    out.push((p.clone(), prefix.join(rel)));
                }
                _ => {}
            }
        }
    }
    Ok(())
}

/// Files to copy: (source, destination relative to the new ChronoSort folder).
fn plan(program_dir: &Path, data: &Path, models: bool) -> Res<Vec<(PathBuf, PathBuf)>> {
    let mut out: Vec<(PathBuf, PathBuf)> =
        PROGRAM_FILES.iter().map(|n| (program_dir.join(n), PathBuf::from(n))).filter(|(s, _)| s.is_file()).collect();
    for d in PROGRAM_DIRS {
        walk(&program_dir.join(d), program_dir, Path::new(""), &mut out, false)?;
    }
    if models {
        for sub in ["models", "tools"] {
            walk(&data.join(sub), data, Path::new(DATA_DIR), &mut out, true)?;
        }
    }
    Ok(out)
}

/// Copy one file via `<name>.part`; a same-size data file already there (an earlier copy to the same stick)
/// is skipped. Program files are always replaced (an update).
fn copy_file(src: &Path, dst: &Path, done: &mut u64, report: &dyn Fn(u64, &str)) -> std::io::Result<bool> {
    let len = std::fs::metadata(src)?.len();
    let name = src.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let is_program = dst.components().any(|c| c.as_os_str() == "exiftool")
        || dst.extension().is_some_and(|x| x == "exe" || x == "dll");
    if !is_program && std::fs::metadata(dst).is_ok_and(|m| m.len() == len) {
        *done += len;
        report(*done, &name);
        return Ok(false);
    }
    if let Some(p) = dst.parent() {
        std::fs::create_dir_all(p)?;
    }
    let part = dst.with_file_name(format!("{name}.part"));
    let mut r = std::fs::File::open(src)?;
    let mut w = std::fs::File::create(&part)?;
    let mut buf = vec![0u8; 4 << 20];
    loop {
        let n = r.read(&mut buf)?;
        if n == 0 {
            break;
        }
        w.write_all(&buf[..n])?;
        *done += n as u64;
        report(*done, &name);
    }
    w.sync_all()?;
    drop(w);
    if std::fs::metadata(&part)?.len() != len {
        let _ = std::fs::remove_file(&part);
        return Err(std::io::Error::other(format!("{name}: the copy is incomplete")));
    }
    // Keep the original's time so the model check ("unchanged since linked") still holds.
    if let Ok(t) = std::fs::metadata(src).and_then(|m| m.modified()) {
        let _ = std::fs::File::options().write(true).open(&part).and_then(|f| f.set_modified(t));
    }
    std::fs::rename(&part, dst)?;
    Ok(true)
}

/// Put a ChronoSort into `<target>\ChronoSort`. `program_dir`: the running program's folder; `data`: its
/// ChronoSortData. `progress(done bytes, total bytes, file name)`.
pub fn make(
    program_dir: &Path,
    data: &Path,
    target: &Path,
    models: bool,
    people: bool,
    progress: &dyn Fn(u64, u64, &str),
) -> Res<Report> {
    if !target.is_dir() {
        return Err("That folder cannot be found.".into());
    }
    let home = target.join("ChronoSort");
    let new_data = home.join(DATA_DIR);
    if home.starts_with(data) {
        return Err("Please choose a folder outside ChronoSort's own data folder.".into());
    }
    if same_dir(&home, program_dir) {
        return Err("ChronoSort is already running from that folder. Choose another drive or folder.".into());
    }
    let mut files = plan(program_dir, data, models)?;
    let all = files.len();
    files.retain(|(s, _)| !crate::too_big_for(target, std::fs::metadata(s).map_or(0, |m| m.len())));
    let left_out = all - files.len();
    let total: u64 = files.iter().map(|(s, _)| std::fs::metadata(s).map_or(0, |m| m.len())).sum();
    if let Ok(free) = cs_platform::free_space(target)
        && free < total + (64 << 20)
    {
        return Err(format!(
            "Not enough space there: {:.1} GB needed, {:.1} GB free. Try without the AI models, or a bigger stick.",
            (total + (64 << 20)) as f64 / 1e9,
            free as f64 / 1e9
        ));
    }
    let mut notes = vec![];
    if left_out > 0 {
        notes.push(format!("{left_out} large AI file(s) were left out. {}", crate::USE_EXFAT));
    }
    let mut done = 0u64;
    let mut copied = 0;
    let emit = |d: u64, f: &str| progress(d, total, f);
    for (src, rel) in &files {
        copied += usize::from(copy_file(src, &home.join(rel), &mut done, &emit).map_err(err)?);
    }
    std::fs::create_dir_all(&new_data).map_err(err)?;

    let missing = if models { crate::ai::bring_runtime(&new_data) } else { vec![] };
    if !missing.is_empty() {
        notes.push(format!(
            "The AI engine may not start on a PC without Microsoft's Visual C++ runtime ({} not found here).",
            missing.join(", ")
        ));
    }

    // The model list, pointing at the copies (stored relative, so drive letters do not matter).
    if models {
        let linked = cs_ai::Linked::load(&crate::ai::models_json(data)).map_err(err)?;
        let mut out = cs_ai::Linked::default();
        let mut skipped_own = false;
        for (pack, roles) in &linked.packs {
            for (role, f) in roles {
                match f.path.strip_prefix(data) {
                    Ok(rel) if new_data.join(rel).is_file() => {
                        let mut g = f.clone();
                        g.path = new_data.join(rel);
                        out.packs.entry(pack.clone()).or_default().insert(role.clone(), g);
                    }
                    Ok(_) => {} // left out as too big, said above
                    Err(_) => skipped_own = true,
                }
            }
        }
        out.save(&new_data.join("models.json")).map_err(err)?;
        if skipped_own {
            notes.push(
                "Model files you linked from other folders were not copied; link them again on the stick if needed."
                    .into(),
            );
        }
    }
    // People: a consistent copy of the database (never over a list already on the stick).
    if people {
        let src_db = data.join("people.db");
        let dst_db = new_data.join("people.db");
        if dst_db.exists() {
            notes.push("The stick already has its own list of people; it was kept as it is.".into());
        } else if src_db.exists() {
            let db = cs_db::Db::open(&src_db).map_err(err)?;
            db.conn().execute("VACUUM INTO ?1", [dst_db.to_string_lossy().as_ref()]).map_err(err)?;
            notes.push(
                "The people you named are on the stick. Keep it safe: it holds their names and face fingerprints."
                    .into(),
            );
        }
    }
    Ok(Report { folder: home, files: copied, bytes: total, notes })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_program_models_and_people() {
        let d = tempfile::tempdir().unwrap();
        let prog = d.path().join("app");
        let data = prog.join(DATA_DIR);
        std::fs::create_dir_all(prog.join("exiftool/lib")).unwrap();
        std::fs::create_dir_all(data.join("models/faces-opencv")).unwrap();
        std::fs::write(prog.join("ChronoSortNative.exe"), b"exe").unwrap();
        std::fs::write(prog.join("exiftool/exiftool.exe"), b"et").unwrap();
        std::fs::write(prog.join("exiftool/lib/x.pm"), b"pm").unwrap();
        let model = data.join("models/faces-opencv/m.onnx");
        std::fs::write(&model, b"model").unwrap();
        std::fs::write(data.join("models/faces-opencv/half.onnx.part"), b"part").unwrap();
        let mut l = cs_ai::Linked::default();
        l.link_verified("faces-opencv", "detector", &model).unwrap();
        l.save(&crate::ai::models_json(&data)).unwrap();
        let db = crate::people::people_db(&data).unwrap();
        db.add_person("Anna").unwrap();
        drop(db);
        let stick = d.path().join("stick");
        std::fs::create_dir_all(&stick).unwrap();
        assert_eq!(info(&data).people, 1);
        let r = make(&prog, &data, &stick, true, true, &|_, _, _| {}).unwrap();
        let home = stick.join("ChronoSort");
        assert!(home.join("ChronoSortNative.exe").is_file());
        assert!(home.join("exiftool/lib/x.pm").is_file());
        assert!(home.join("ChronoSortData/models/faces-opencv/m.onnx").is_file());
        assert!(!home.join("ChronoSortData/models/faces-opencv/half.onnx.part").exists());
        assert_eq!(crate::people::list(&home.join("ChronoSortData")).unwrap().len(), 1);
        let moved = cs_ai::Linked::load(&home.join("ChronoSortData/models.json")).unwrap();
        assert!(moved.packs["faces-opencv"]["detector"].path.starts_with(home.join("ChronoSortData")));
        assert!(r.files >= 4);
        // Into its own folder: refused.
        assert!(make(&prog, &data, &data, false, false, &|_, _, _| {}).is_err());
    }
}
