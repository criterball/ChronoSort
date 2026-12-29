//! The local AI parts: which models fit this PC, which ones are set up, and verified downloads of the ones the
//! user asks for (the only network use in ChronoSort: photos never leave the PC). Moved from the Tauri app's
//! `main.rs` (2026-11-28); every folder is now under the given ChronoSort data folder (`ChronoSortData`).
//!
//! Layout: `<data>/models.json` (what is linked), `<data>/models/<pack>/<file>` (downloaded models),
//! `<data>/tools/<pack>/app/` (unpacked programs such as llama.cpp).

use crate::{Res, err};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// One pack as the Settings screen shows it.
#[derive(Clone, Debug)]
pub struct PackView {
    pub pack: cs_ai::Pack,
    pub approx_bytes: u64,
    pub fit: cs_ai::Fit,
    pub status: cs_ai::PackStatus,
    pub downloadable: bool,
    /// role -> linked path
    pub linked: BTreeMap<String, PathBuf>,
    /// role -> the linked file is the exact checked one
    pub verified: BTreeMap<String, bool>,
    /// Some linked files live in ChronoSort's own folders (they can be deleted from here).
    pub owns_files: bool,
}

#[derive(Clone, Debug)]
pub struct Overview {
    pub ram_bytes: Option<u64>,
    pub gpus: Vec<cs_platform::Gpu>,
    pub assessment: cs_ai::Assessment,
    /// purpose ("faces" / "vision" / "engine") -> pack id
    pub recommended: BTreeMap<String, String>,
    pub packs: Vec<PackView>,
    pub models_dir: PathBuf,
    pub free_bytes: Option<u64>,
}

impl Overview {
    pub fn pack(&self, id: &str) -> Option<&PackView> {
        self.packs.iter().find(|p| p.pack.id == id)
    }
    /// Recommended parts that are not set up yet and can be downloaded (for the Home offer).
    pub fn missing_recommended(&self) -> Vec<&PackView> {
        self.recommended
            .values()
            .filter_map(|id| self.pack(id))
            .filter(|p| p.status != cs_ai::PackStatus::Ready && p.downloadable)
            .collect()
    }
}

/// Progress of a download or of checking a file.
#[derive(Clone, Debug, Default)]
pub struct ModelProgress {
    pub pack: String,
    pub file: String,
    /// "download" or "check"
    pub phase: &'static str,
    pub index: usize,
    pub files: usize,
    pub done: u64,
    pub total: u64,
}

pub fn models_json(data: &Path) -> PathBuf {
    data.join("models.json")
}
pub fn models_dir(data: &Path) -> PathBuf {
    data.join("models")
}
pub fn tools_dir(data: &Path) -> PathBuf {
    data.join("tools")
}

/// Folder a pack's own files live in: models, or programs.
fn pack_home(data: &Path, p: &cs_ai::Pack) -> PathBuf {
    if p.unpack { tools_dir(data) } else { models_dir(data) }.join(&p.id)
}

/// The file linked for `pack` / `role` if that pack is ready (e.g. the face models, the vision model).
pub fn ready_file(data: &Path, pack: &str, role: &str) -> Option<PathBuf> {
    let linked = cs_ai::Linked::load(&models_json(data)).ok()?;
    let cat = cs_ai::catalogue();
    let p = cat.packs.iter().find(|p| p.id == pack)?;
    (linked.status(p) == cs_ai::PackStatus::Ready).then(|| linked.packs.get(pack)?.get(role).map(|f| f.path.clone()))?
}

/// Point the video previewer at the FFmpeg helper if it is set up (else at nothing).
pub fn refresh_ffmpeg(data: &Path) {
    cs_thumb::set_ffmpeg(ready_file(data, "ffmpeg", "archive"));
}

/// The Microsoft C++ runtime files the AI engine (llama.cpp) needs. Many PCs have them, a freshly set up one may not.
const RUNTIME: [&str; 3] = ["msvcp140.dll", "vcruntime140.dll", "vcruntime140_1.dll"];

/// Put this PC's copy of those files beside every engine in `<data>/tools`, so the engine also starts on a PC
/// without them. Files already there stay. Returns the names that are still missing.
pub fn bring_runtime(data: &Path) -> Vec<&'static str> {
    let mut missing = Vec::new();
    if !cfg!(windows) {
        return missing;
    }
    let system = std::env::var_os("SystemRoot").map(|r| PathBuf::from(r).join("System32")).unwrap_or_default();
    for pack in std::fs::read_dir(tools_dir(data)).into_iter().flatten().flatten() {
        let Some(server) = find_file(&pack.path(), "llama-server.exe") else { continue };
        let Some(dir) = server.parent() else { continue };
        for name in RUNTIME {
            let dst = dir.join(name);
            if dst.is_file() {
                continue;
            }
            let part = dir.join(format!("{name}.part"));
            let ok = std::fs::copy(system.join(name), &part).and_then(|_| std::fs::rename(&part, &dst)).is_ok();
            if !ok {
                let _ = std::fs::remove_file(&part);
                if !missing.contains(&name) {
                    missing.push(name);
                }
            }
        }
    }
    missing
}

/// First file called `name` below `dir` (archives may or may not have a top folder).
fn find_file(dir: &Path, name: &str) -> Option<PathBuf> {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).ok()?.flatten() {
            let p = e.path();
            let ft = e.file_type().ok()?;
            if ft.is_dir() {
                stack.push(p);
            } else if ft.is_file() && e.file_name().to_string_lossy().eq_ignore_ascii_case(name) {
                return Some(p);
            }
        }
    }
    None
}

/// The hardware check and every pack with its state. Reads the PC (memory, graphics cards); no network.
pub fn overview(data: &Path) -> Res<Overview> {
    refresh_ffmpeg(data);
    let hw = cs_ai::Hardware::detect();
    let assessment = cs_ai::assess(&hw);
    let cat = cs_ai::catalogue();
    let linked = cs_ai::Linked::load(&models_json(data)).map_err(err)?;
    let ready =
        |id: &str| cat.packs.iter().find(|p| p.id == id).is_some_and(|p| linked.status(p) == cs_ai::PackStatus::Ready);
    let recommended = cs_ai::recommend(&cat, assessment.tier, &ready);
    let (mdir, tdir) = (models_dir(data), tools_dir(data));
    let packs = cat
        .packs
        .iter()
        .map(|p| {
            let m = linked.packs.get(&p.id);
            PackView {
                approx_bytes: p.approx_bytes(),
                fit: cs_ai::fit(p, &hw),
                status: linked.status(p),
                downloadable: p.downloadable(),
                linked: m.map(|m| m.iter().map(|(r, f)| (r.clone(), f.path.clone())).collect()).unwrap_or_default(),
                verified: m.map(|m| m.iter().map(|(r, f)| (r.clone(), f.verified)).collect()).unwrap_or_default(),
                owns_files: m
                    .is_some_and(|m| m.values().any(|f| f.path.starts_with(&mdir) || f.path.starts_with(&tdir))),
                pack: p.clone(),
            }
        })
        .collect();
    let _ = std::fs::create_dir_all(&mdir);
    Ok(Overview {
        ram_bytes: hw.ram_bytes,
        gpus: cs_platform::gpus(),
        assessment,
        recommended,
        packs,
        free_bytes: cs_platform::free_space(&mdir).ok(),
        models_dir: mdir,
    })
}

/// Remember a model file the user already has. The file is only read (header, size, checksum).
pub fn link_file(data: &Path, pack: &str, role: &str, path: &Path, progress: &dyn Fn(ModelProgress)) -> Res<()> {
    let cat = cs_ai::catalogue();
    let p = cat.packs.iter().find(|p| p.id == pack).ok_or("unknown model")?;
    let file = models_json(data);
    let mut linked = cs_ai::Linked::load(&file).map_err(err)?;
    let index = p.files.iter().position(|f| f.role == role).unwrap_or(0);
    let name = p.files.get(index).map(|f| f.name.clone()).unwrap_or_default();
    let emit = |done, total| {
        progress(ModelProgress {
            pack: pack.to_string(),
            file: name.clone(),
            phase: "check",
            index,
            files: p.files.len(),
            done,
            total,
        })
    };
    linked.link(p, role, path, &emit).map_err(err)?;
    linked.save(&file).map_err(err)
}

/// Download every missing file of a pack (checked by size + SHA-256), then link it. A stopped download
/// (`cancel`) keeps its part file and continues next time.
pub fn download(data: &Path, pack: &str, progress: &dyn Fn(ModelProgress), cancel: &AtomicBool) -> Res<()> {
    let cat = cs_ai::catalogue();
    let p = cat.packs.iter().find(|p| p.id == pack).ok_or("unknown model")?;
    if !p.downloadable() {
        return Err("This model cannot be downloaded (its source has not been checked yet).".into());
    }
    let file = models_json(data);
    let mut linked = cs_ai::Linked::load(&file).map_err(err)?;
    let dir = pack_home(data, p);
    std::fs::create_dir_all(&dir).map_err(err)?;
    if let Some(f) = p.files.iter().find(|f| crate::too_big_for(&dir, f.bytes.unwrap_or(0))) {
        return Err(format!("{} is {:.1} GB. {}", f.name, f.bytes.unwrap_or(0) as f64 / 1e9, crate::USE_EXFAT));
    }
    // Free space: what is still missing, plus 1 GB to spare.
    let todo: Vec<_> = p
        .files
        .iter()
        .enumerate()
        .filter(|(_, f)| !linked.packs.get(&p.id).and_then(|m| m.get(&f.role)).is_some_and(|l| l.verified))
        .collect();
    let need: u64 = todo
        .iter()
        .map(|(_, f)| {
            let part = std::fs::metadata(cs_ai::download::part_path(&dir.join(&f.name))).map_or(0, |m| m.len());
            f.bytes.unwrap_or(0).saturating_sub(part)
        })
        .sum();
    if let Ok(free) = cs_platform::free_space(&dir)
        && free < need + (1 << 30)
    {
        return Err(format!(
            "Not enough free disk space: {:.1} GB needed, {:.1} GB free.",
            (need + (1 << 30)) as f64 / 1e9,
            free as f64 / 1e9
        ));
    }
    cancel.store(false, Ordering::Relaxed);
    for (i, f) in todo {
        let dest = dir.join(&f.name);
        let emit = |done, total| {
            progress(ModelProgress {
                pack: p.id.clone(),
                file: f.name.clone(),
                phase: if done < total || total == 0 { "download" } else { "check" },
                index: i,
                files: p.files.len(),
                done,
                total,
            })
        };
        cs_ai::download::fetch(
            f.url.as_deref().ok_or("no url")?,
            &dest,
            f.bytes.ok_or("no size")?,
            f.sha256.as_deref().ok_or("no checksum")?,
            &emit,
            cancel,
        )
        .map_err(err)?;
        let target = if p.unpack {
            // A checked program archive: unpack into our own folder, then drop the zip.
            let app_dir = dir.join("app");
            if app_dir.exists() {
                std::fs::remove_dir_all(&app_dir).map_err(err)?;
            }
            cs_ai::unpack::extract_zip(&dest, &app_dir).map_err(err)?;
            let _ = std::fs::remove_file(&dest);
            let entry = p.entry.as_deref().ok_or("no entry")?;
            let found = find_file(&app_dir, entry).ok_or_else(|| format!("{entry} is missing from the download"))?;
            bring_runtime(data);
            found
        } else {
            dest
        };
        linked.link_verified(&p.id, &f.role, &target).map_err(err)?;
        linked.save(&file).map_err(err)?; // keep finished files even if a later one fails
    }
    refresh_ffmpeg(data);
    Ok(())
}

/// Delete a pack's files from ChronoSort's own folders (downloads and unfinished parts) and forget them.
/// Files elsewhere (the user's own) are never touched.
pub fn delete_files(data: &Path, pack: &str) -> Res<()> {
    let cat = cs_ai::catalogue();
    let p = cat.packs.iter().find(|p| p.id == pack).ok_or("unknown model")?;
    let dir = pack_home(data, p);
    if p.unpack {
        // Programs: the whole folder is ours (pack ids come from the catalogue).
        match std::fs::remove_dir_all(&dir) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", dir.display())),
        }
    }
    for f in &p.files {
        // Only names from the catalogue, only inside our own folder.
        for path in [dir.join(&f.name), cs_ai::download::part_path(&dir.join(&f.name))] {
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("{}: {e}", path.display())),
            }
        }
    }
    let _ = std::fs::remove_dir(&dir); // only if empty
    let file = models_json(data);
    let mut linked = cs_ai::Linked::load(&file).map_err(err)?;
    let (mdir, tdir) = (models_dir(data), tools_dir(data));
    // Forget only the files deleted here; links to the user's own files stay.
    if let Some(m) = linked.packs.get_mut(&p.id) {
        m.retain(|_, f| !f.path.starts_with(&mdir) && !f.path.starts_with(&tdir));
        if m.is_empty() {
            linked.unlink(&p.id);
        }
        linked.save(&file).map_err(err)?;
    }
    refresh_ffmpeg(data);
    Ok(())
}

/// Forget a linked model. The model files themselves are never deleted.
pub fn unlink(data: &Path, pack: &str) -> Res<()> {
    let file = models_json(data);
    let mut linked = cs_ai::Linked::load(&file).map_err(err)?;
    linked.unlink(pack);
    linked.save(&file).map_err(err)?;
    refresh_ffmpeg(data);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overview_of_an_empty_data_folder() {
        let d = tempfile::tempdir().unwrap();
        let o = overview(d.path()).unwrap();
        assert!(!o.packs.is_empty());
        assert!(o.packs.iter().all(|p| p.status != cs_ai::PackStatus::Ready));
        assert!(d.path().join("models").is_dir());
        assert_eq!(ready_file(d.path(), "faces-opencv", "detector"), None);
    }

    #[cfg(windows)]
    #[test]
    fn the_engine_brings_its_runtime() {
        let d = tempfile::tempdir().unwrap();
        let app = d.path().join("tools/llama-cpp-cpu/app");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::write(app.join("llama-server.exe"), b"x").unwrap();
        std::fs::write(app.join("msvcp140.dll"), b"own").unwrap();
        let missing = bring_runtime(d.path());
        assert_eq!(std::fs::read(app.join("msvcp140.dll")).unwrap(), b"own", "never replaced");
        for n in RUNTIME {
            assert!(app.join(n).is_file() || missing.contains(&n), "{n}");
        }
    }

    #[test]
    fn delete_never_touches_files_outside_our_folders() {
        let d = tempfile::tempdir().unwrap();
        let own = d.path().join("mine.onnx");
        std::fs::write(&own, b"x").unwrap();
        delete_files(d.path(), &cs_ai::catalogue().packs[0].id).unwrap();
        assert!(own.is_file());
    }
}
