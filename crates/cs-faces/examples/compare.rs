//! Compare face recognisers on one folder of photos: `<person>/<photo>.jpg`, or FG-NET names (`012A07.JPG` = person
//! 12, aged 7). cargo run --release -p cs-faces --example compare -- DETECTOR SET RECOGNISER...
//!
//! Only photos with exactly one face count. For each model: how many same-person pairs are missed at the strictness
//! where 1 % / 0.1 % of the different-person pairs would be mixed up. That is fair to models whose scores differ.
use cs_faces::group::{Clue, group};
use cs_faces::{FaceModels, MIN_SCORE, align, similarity};
use rayon::prelude::*;
use std::path::{Path, PathBuf};

struct Sample {
    person: String,
    age: Option<u32>,
    print: Vec<f32>,
}

fn photos(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()) {
        if e.is_dir() {
            photos(&e, out);
        } else if e.extension().is_some_and(|x| x.eq_ignore_ascii_case("jpg") || x.eq_ignore_ascii_case("jpeg")) {
            out.push(e);
        }
    }
}

fn label(p: &Path) -> Option<(String, Option<u32>)> {
    let name = p.file_stem()?.to_str()?.to_uppercase();
    if let Some((who, age)) = name.split_once('A')
        && who.len() == 3
        && who.bytes().all(|b| b.is_ascii_digit())
    {
        return Some((who.into(), age.get(..2)?.parse().ok()));
    }
    Some((p.parent()?.file_name()?.to_str()?.into(), None))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let a: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let mut files = vec![];
    photos(&a[1], &mut files);
    files.sort();
    let unit = |mut v: Vec<f32>| {
        let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        v.iter_mut().for_each(|x| *x /= n);
        v
    };
    let models: Vec<FaceModels> = a[2..].iter().map(|r| FaceModels::load(&a[0], r)).collect::<Result<_, _>>()?;
    // The first model, the first with mirror image, and all models with mirror image together.
    for (what, use_, mirror) in
        [("first model", 1, false), ("all models, mirror", models.len(), true)].into_iter().take(models.len())
    {
        let m = &models[0];
        let t = std::time::Instant::now();
        let s: Vec<Sample> = files
            .par_iter()
            .filter_map(|f| {
                let img = image::open(f).ok()?.to_rgb8();
                let faces = m.detect(&img, MIN_SCORE).ok()?;
                let [face] = faces.as_slice() else { return None };
                let (person, age) = label(f)?;
                let cut = align(&img, &face.landmarks);
                let mut print = vec![];
                for m in &models[..use_] {
                    let mut v = m.fingerprint(&cut).ok()?;
                    if mirror {
                        let f = m.fingerprint(&image::imageops::flip_horizontal(&cut)).ok()?;
                        v.iter_mut().zip(f).for_each(|(a, b)| *a += b);
                    }
                    print.extend(unit(v));
                }
                Some(Sample { person, age, print: unit(print) })
            })
            .collect();
        println!("\n{}: {} of {} photos usable, {:.0} s", what, s.len(), files.len(), t.elapsed().as_secs_f32());
        report("everyone", &s, |_, _| true);
        if s.iter().any(|x| x.age.is_some()) {
            let kid = |x: &Sample| x.age.is_some_and(|a| (2..=12).contains(&a));
            report("children 2-12", &s, |x, y| kid(x) && kid(y));
            let close = |x: &Sample, y: &Sample| x.age.zip(y.age).is_some_and(|(a, b)| a.abs_diff(b) <= 3);
            report("children 2-12, at most 3 years apart", &s, |x, y| kid(x) && kid(y) && close(x, y));
            for (who, from, to) in [("children 2-12", 2, 12), ("adults 18+", 18, 99)] {
                let part: Vec<&Sample> = s.iter().filter(|x| x.age.is_some_and(|a| (from..=to).contains(&a))).collect();
                grouping(who, &part);
            }
            report("adults 18+", &s, |x, y| x.age.zip(y.age).is_some_and(|(a, b)| a >= 18 && b >= 18));
        }
    }
    Ok(())
}

/// How good the groups are: wrong pairs inside groups, and same-person pairs that ended up together.
fn grouping(what: &str, s: &[&Sample]) {
    let embs: Vec<Vec<f32>> = s.iter().map(|x| x.print.clone()).collect();
    let clues: Vec<Clue> = (0..s.len()).map(|photo| Clue { photo, who: None }).collect();
    let all: usize = (0..s.len()).map(|i| s[i + 1..].iter().filter(|y| y.person == s[i].person).count()).sum();
    for join in [0.5, 0.54, 0.58, 0.6, 0.62, 0.66] {
        let g = group(&embs, &clues, join, join - 0.08);
        let (mut good, mut bad, mut mixed) = (0, 0, 0);
        for f in &g.groups {
            let b = bad;
            for (k, &i) in f.iter().enumerate() {
                for &j in &f[k + 1..] {
                    if s[i].person == s[j].person { good += 1 } else { bad += 1 }
                }
            }
            mixed += usize::from(bad > b);
        }
        let right = g.maybe.iter().filter(|m| s[g.groups[m.0][0]].person == s[g.groups[m.1][0]].person).count();
        println!(
            "    groups, {what}, join {join}: {} groups, {mixed} mixed, {:.1} % of pairs in groups wrong, {:.1} % of same-person pairs together, questions {} ({right} yes)",
            g.groups.len(),
            100.0 * bad as f32 / (good + bad).max(1) as f32,
            100.0 * good as f32 / all as f32,
            g.maybe.len()
        );
    }
}

fn report(what: &str, s: &[Sample], keep: impl Fn(&Sample, &Sample) -> bool) {
    let (mut same, mut diff) = (vec![], vec![]);
    for (i, x) in s.iter().enumerate() {
        for y in s[i + 1..].iter().filter(|y| keep(x, y)) {
            if x.person == y.person { &mut same } else { &mut diff }.push(similarity(&x.print, &y.print));
        }
    }
    if same.is_empty() || diff.is_empty() {
        return;
    }
    diff.sort_by(|a, b| b.total_cmp(a));
    let share =
        |v: &[f32], f: &dyn Fn(f32) -> bool| 100.0 * v.iter().filter(|&&x| f(x)).count() as f32 / v.len() as f32;
    println!("  {what}: {} same-person pairs, {} different", same.len(), diff.len());
    for mix in [0.01, 0.001] {
        let t = diff[((diff.len() as f32 * mix) as usize).min(diff.len() - 1)];
        println!("    at {t:.3} ({} % mixed up): {:.1} % missed", mix * 100.0, share(&same, &|x| x <= t));
    }
    for t in [0.25, 0.3, 0.363, 0.42, 0.5, 0.6] {
        print!("    {t}: mixed {:.2} % missed {:.1} %;", share(&diff, &|x| x >= t), share(&same, &|x| x < t));
    }
    println!();
}
