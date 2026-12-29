//! `cs-app`: ChronoSort's application logic without any user interface: the edit session, photo information
//! (ExifTool), lossless crop and removing information, wallpaper, file housekeeping with Undo. The native UI
//! (`apps/chronosort-native`) calls it from worker threads. Moved here from the Tauri app's `src-tauri`
//! (2026-11-27); the logic is the same, only the Tauri glue is gone.

pub mod ai;
pub mod batch;
pub mod create;
pub mod dups;
pub mod edit;
pub mod exiftool;
pub mod facetags;
pub mod fileops;
pub mod meta;
pub mod migrate;
pub mod people;
pub mod places;
pub mod portable;
pub mod print;
pub mod privacy;
pub mod rating;
pub mod roam;
pub mod sort;
pub mod streetmap;
pub mod tagmove;
pub mod thumbcache;
pub mod vision;
pub mod wallpaper;

use std::path::Path;

pub type Res<T> = Result<T, String>;

pub fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

pub fn now_unix() -> i64 {
    cs_model::civil::system_to_unix(std::time::SystemTime::now())
}

/// Does a file of `len` bytes not fit on the drive of `dir`, whatever its free space (FAT32)?
pub fn too_big_for(dir: &Path, len: u64) -> bool {
    cs_platform::max_file_size(dir).is_some_and(|m| len > m)
}

/// What to do about it, for messages.
pub const USE_EXFAT: &str =
    "This drive is formatted as FAT32, which cannot hold files over 4 GB. Use a drive formatted as exFAT or NTFS.";

/// Progress of a job over many files.
#[derive(Clone, Copy, Debug, Default, serde::Serialize)]
pub struct Progress {
    pub done: usize,
    pub total: usize,
    pub bytes: u64,
}

/// The real format from the first bytes (a renamed file is still recognised).
pub fn real_format(p: &Path) -> cs_scan::Format {
    use std::io::Read;
    let mut head = [0u8; 512];
    let n = std::fs::File::open(p).and_then(|mut f| f.read(&mut head)).unwrap_or(0);
    let ext = p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    cs_scan::sniff(&head[..n], &ext)
}

/// The picture as RGB for showing, printing and the like (longest side at most `side`), its colours made sRGB.
pub fn srgb(img: &cs_image::Image, side: u32) -> Res<image::RgbImage> {
    Ok(in_colours(cs_image::preview_rgb8(img, side)?, img, &cs_thumb::colour::Screen::default()))
}

/// `rgb` was made from `img`: its colours for that screen.
pub(crate) fn in_colours(
    rgb: image::RgbImage,
    img: &cs_image::Image,
    screen: &cs_thumb::colour::Screen,
) -> image::RgbImage {
    use cs_thumb::colour;
    match &img.icc {
        Some(icc) => colour::rgb(rgb, Some(icc), screen),
        None => colour::rgb(rgb, colour::of_heic(None, img.cicp.map(|c| c.primaries)).as_deref(), screen),
    }
}

/// Open any picture, RAW files through their embedded preview when the codecs cannot read them.
pub fn open_any(p: &Path) -> Res<cs_image::Photo> {
    match cs_image::open(p) {
        Ok(ph) => Ok(ph),
        Err(e) => {
            if real_format(p).kind() == cs_model::MediaKind::Image
                && let Some(jpg) = cs_meta::raw_preview(p)
            {
                return cs_image::open_bytes(&jpg).map_err(|_| e);
            }
            Err(e)
        }
    }
}

/// Key of a file's thumbnail in the shared cache (`ChronoSortData\cache`): path, size and modified time, so a
/// changed file gets a new thumbnail. The File browser, Duplicates and People all use it.
pub fn thumb_key(p: &Path, m: &std::fs::Metadata) -> String {
    let mut h = blake3::Hasher::new();
    h.update(b"fthumb1\0");
    h.update(p.as_os_str().as_encoded_bytes());
    h.update(&m.len().to_le_bytes());
    let t = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
    h.update(&t.to_le_bytes());
    h.finalize().to_hex()[..32].to_string()
}
