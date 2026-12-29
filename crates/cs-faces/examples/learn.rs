//! Does it help to learn what differs between two people the user has named? FG-NET photos (`012A07.JPG` = person 12,
//! aged 7), pairs of children, a few named faces each, the other faces to be told apart.
//! cargo run --release -p cs-faces --example learn -- DETECTOR RECOGNISER SET FROM_AGE TO_AGE
use cs_faces::{FaceModels, MIN_SCORE, similarity};
use rayon::prelude::*;
use std::collections::BTreeMap;
use std::path::PathBuf;

type Print = Vec<f32>;

fn mean(v: &[&Print]) -> Print {
    (0..v[0].len()).map(|k| v.iter().map(|x| x[k]).sum::<f32>() / v.len() as f32).collect()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let (from, to): (u32, u32) = (a[3].parse()?, a[4].parse()?);
    let m = FaceModels::load(a[0].as_ref(), a[1].as_ref())?;
    let mut files: Vec<PathBuf> = std::fs::read_dir(&a[2])?.flatten().map(|e| e.path()).collect();
    files.sort();
    let all: Vec<(String, Print)> = files
        .par_iter()
        .filter_map(|f| {
            let name = f.file_stem()?.to_str()?.to_uppercase();
            let (who, age) = name.split_once('A')?;
            let age: u32 = age.get(..2)?.parse().ok()?;
            let img = image::open(f).ok()?.to_rgb8();
            let faces = m.detect(&img, MIN_SCORE).ok()?;
            let [face] = faces.as_slice() else { return None };
            (from..=to).contains(&age).then_some(())?;
            Some((who.to_string(), m.embed(&img, face).ok()?))
        })
        .collect();
    let mut by: BTreeMap<&str, Vec<&Print>> = BTreeMap::new();
    for (who, p) in &all {
        by.entry(who).or_default().push(p);
    }
    for named in [2usize, 3, 4, 5] {
        let kids: Vec<&Vec<&Print>> = by.values().filter(|v| v.len() > named).collect();
        // Most alike pairs first: the nearest thing to brothers and sisters in this set.
        let mut pairs: Vec<(f32, usize, usize)> = vec![];
        for i in 0..kids.len() {
            for j in i + 1..kids.len() {
                pairs.push((similarity(&mean(kids[i]), &mean(kids[j])), i, j));
            }
        }
        pairs.sort_by(|x, y| y.0.total_cmp(&x.0));
        let top = (pairs.len() / 10).max(1);
        for (what, part) in [("all pairs", &pairs[..]), ("most alike tenth", &pairs[..top])] {
            let (mut n, mut wrong) = (0, [0; 3]);
            for &(_, i, j) in part {
                // Take turns: every photo is once the unknown one, the next `named` of each child are the named ones.
                for (own, other) in [(kids[i], kids[j]), (kids[j], kids[i])] {
                    for t in 0..own.len() {
                        let x = own[t];
                        let mine: Vec<&Print> = (1..=named).map(|k| own[(t + k) % own.len()]).collect();
                        let theirs: Vec<&Print> = (0..named).map(|k| other[(t + k) % other.len()]).collect();
                        let near = |v: &[&Print]| v.iter().map(|y| similarity(x, y)).fold(-1.0, f32::max);
                        let avg = |v: &[&Print]| v.iter().map(|y| similarity(x, y)).sum::<f32>() / v.len() as f32;
                        n += 1;
                        wrong[0] += usize::from(near(&mine) <= near(&theirs));
                        wrong[1] += usize::from(avg(&mine) <= avg(&theirs));
                        // What differs between the two: the line between their averages, cut in the middle.
                        let (a, b) = (mean(&mine), mean(&theirs));
                        let side: f32 = (0..x.len()).map(|k| (a[k] - b[k]) * (x[k] - (a[k] + b[k]) / 2.0)).sum();
                        wrong[2] += usize::from(side <= 0.0);
                    }
                }
            }
            println!(
                "{named} named faces each, {what} ({n} tries, {} children): wrong by closest face {:.1} %, by all faces {:.1} %, by what differs {:.1} %",
                kids.len(),
                100.0 * wrong[0] as f32 / n as f32,
                100.0 * wrong[1] as f32 / n as f32,
                100.0 * wrong[2] as f32 / n as f32
            );
        }
    }
    Ok(())
}
