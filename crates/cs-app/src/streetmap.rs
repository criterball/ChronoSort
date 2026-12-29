//! Streets for the offline map: a region is downloaded once (OpenStreetMap extract from Geofabrik), turned into a small
//! street file in `<data>/maps`, and the big download is removed again. From then on nothing goes online.

use crate::{Res, err};
use cs_map::streets::{self, About};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

/// Bigger extracts would need too much memory to convert on a normal PC.
pub const MOST: u64 = 1_200_000_000;

#[derive(Clone, Debug, PartialEq)]
pub struct Region {
    /// "South Australia"
    pub name: String,
    /// "Australia and Oceania › Australia"
    pub inside: String,
    pub url: String,
}

pub fn dir(data: &Path) -> PathBuf {
    data.join("maps")
}

/// Use the street files that are there. Returns those that cannot be read.
pub fn start(data: &Path) -> Vec<(PathBuf, String)> {
    streets::load(&dir(data))
}

/// The regions there are maps for (asks the server).
pub fn regions() -> Res<Vec<Region>> {
    read_regions(&cs_ai::download::map_list().map_err(err)?)
}

fn read_regions(json: &[u8]) -> Res<Vec<Region>> {
    let v: serde_json::Value = serde_json::from_slice(json).map_err(|_| "The list of regions could not be read.")?;
    let all: std::collections::HashMap<&str, &serde_json::Value> = v["features"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| Some((f["properties"]["id"].as_str()?, &f["properties"])))
        .collect();
    let name = |p: &serde_json::Value| p["name"].as_str().unwrap_or_default().replace("<br />", " ");
    let mut out: Vec<Region> = all
        .values()
        .filter_map(|p| {
            let mut inside = Vec::new();
            let mut up = p["parent"].as_str();
            while let Some(q) = up.and_then(|u| all.get(u)).filter(|_| inside.len() < 5) {
                inside.insert(0, name(q));
                up = q["parent"].as_str();
            }
            let url = p["urls"]["pbf"].as_str()?.to_string();
            Some(Region { name: name(p), inside: inside.join(" › "), url })
        })
        .collect();
    out.sort_by_key(|r| (r.name.to_lowercase(), r.inside.clone()));
    if out.is_empty() { Err("The list of regions is empty.".into()) } else { Ok(out) }
}

/// Where the newest map of the region is, and how big the download is.
pub fn size(r: &Region) -> Res<(String, u64)> {
    cs_ai::download::map_size(&r.url).map_err(err)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    /// Bytes done and in all.
    Download(u64, u64),
    /// 0.0 to 1.0.
    Convert(f32),
}

fn file_name(name: &str) -> String {
    let n: String = name.chars().map(|c| if c.is_alphanumeric() || " -_".contains(c) { c } else { '_' }).collect();
    format!("{}.streets", n.trim())
}

/// Download a region and get its streets.
pub fn add(
    data: &Path,
    name: &str,
    (url, bytes): (&str, u64),
    step: &(dyn Fn(Step) + Sync),
    stop: &AtomicBool,
) -> Res<About> {
    let d = dir(data);
    std::fs::create_dir_all(&d).map_err(err)?;
    let last = url.rsplit('/').next().unwrap_or("map.osm.pbf");
    let pbf = d.join(file_name(last)).with_extension("download");
    if cs_platform::free_space(&d).is_ok_and(|f| f < bytes + bytes / 2) {
        return Err("There is not enough free space for this map next to ChronoSort.".into());
    }
    if crate::too_big_for(&d, bytes) {
        return Err(crate::USE_EXFAT.into());
    }
    if !std::fs::metadata(&pbf).is_ok_and(|m| m.len() == bytes) {
        cs_ai::download::fetch_map(url, &pbf, bytes, &|a, b| step(Step::Download(a, b)), stop).map_err(err)?;
    }
    let r = add_file(data, &pbf, name, step, stop);
    // Stopped while converting: keep the download, so it is not needed again.
    if r.is_ok() || !stop.load(std::sync::atomic::Ordering::Relaxed) {
        let _ = std::fs::remove_file(&pbf);
    }
    r
}

/// Get the streets out of an extract that is already here. The file itself is only read.
pub fn add_file(data: &Path, pbf: &Path, name: &str, step: &(dyn Fn(Step) + Sync), stop: &AtomicBool) -> Res<About> {
    if std::fs::metadata(pbf).map_err(err)?.len() > MOST {
        return Err("This map is too big. Please take a smaller region (a state or a part of the country).".into());
    }
    let d = dir(data);
    std::fs::create_dir_all(&d).map_err(err)?;
    streets::close();
    let r = streets::convert(pbf, &d.join(file_name(name)), name, &|f| step(Step::Convert(f)), stop);
    start(data);
    r.map_err(err)
}

/// Remove the streets of a region (they can be downloaded again).
pub fn remove(data: &Path, file: &Path) -> Res<()> {
    if file.parent() != Some(&dir(data)) || file.extension().is_none_or(|e| e != "streets") {
        return Err("This is not one of ChronoSort's street maps.".into());
    }
    streets::close();
    let r = std::fs::remove_file(file).map_err(err);
    start(data);
    r
}

/// Parts of stopped downloads: how many bytes.
pub fn leftovers(data: &Path) -> Vec<(PathBuf, u64)> {
    let part = |p: &Path| p.extension().is_some_and(|x| x == "part" || x == "download");
    std::fs::read_dir(dir(data))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| part(&e.path()))
        .filter_map(|e| Some((e.path(), e.metadata().ok()?.len())))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_of_regions() {
        let j = br#"{"features":[
            {"properties":{"id":"oz","name":"Australia","parent":"o","urls":{"pbf":"https://download.geofabrik.de/oz.osm.pbf"}}},
            {"properties":{"id":"o","name":"Australia and Oceania","urls":{"pbf":"https://download.geofabrik.de/o.osm.pbf"}}},
            {"properties":{"id":"sa","name":"South Australia","parent":"oz","urls":{"pbf":"https://download.geofabrik.de/sa.osm.pbf"}}}]}"#;
        let r = read_regions(j).unwrap();
        assert_eq!(r.len(), 3);
        assert_eq!(
            (r[2].name.as_str(), r[2].inside.as_str()),
            ("South Australia", "Australia and Oceania › Australia")
        );
        assert!(read_regions(b"<html>").is_err() && read_regions(b"{}").is_err());
    }

    #[test]
    fn only_own_files_are_removed() {
        let d = tempfile::tempdir().unwrap();
        let other = d.path().join("photo.jpg");
        std::fs::write(&other, b"x").unwrap();
        assert!(remove(d.path(), &other).is_err() && other.exists());
        let m = dir(d.path());
        std::fs::create_dir_all(&m).unwrap();
        std::fs::write(m.join("notes.txt"), b"x").unwrap();
        assert!(remove(d.path(), &m.join("notes.txt")).is_err() && m.join("notes.txt").exists());
        assert_eq!(file_name("Bosnia/Herzegovina: all"), "Bosnia_Herzegovina_ all.streets");
    }
}
