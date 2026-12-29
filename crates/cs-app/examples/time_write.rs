//! How long does writing into photos take? Works on copies in a new folder inside WORK, which it removes again.
//! cargo run --release -p cs-app --example time_write -- PHOTO WORK [COUNT]

use std::io::Write;
use std::time::Instant;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let a: Vec<_> = std::env::args_os().skip(1).collect();
    let [photo, work, ..] = a.as_slice() else { return Err("PHOTO WORK [COUNT]".into()) };
    let count: usize = a.get(2).and_then(|c| c.to_str()?.parse().ok()).unwrap_or(20);
    let bytes = std::fs::read(photo)?;
    let dir = tempfile::tempdir_in(work)?;
    let files: Vec<_> = (0..count).map(|i| dir.path().join(format!("{i:03}.jpg"))).collect();
    for f in &files {
        std::fs::write(f, &bytes)?;
    }
    println!("{count} photos of {} KB", bytes.len() / 1024);
    let per = |t: Instant| t.elapsed().as_secs_f64() * 1000.0 / count as f64;
    let t = Instant::now();
    for i in 0..count {
        let mut f = std::fs::File::create(dir.path().join(format!("{i:03}.raw")))?;
        f.write_all(&bytes)?;
        f.sync_all()?;
    }
    println!("only saving, forced to the disk: {:.1} ms per photo", per(t));
    for stars in [3, 5, 0] {
        let t = Instant::now();
        let r = cs_app::rating::rate_files(&files, stars, |_| {})?;
        println!("{stars} stars: {:.1} ms per photo ({} done, {} failed)", per(t), r.done, r.failed.len());
    }
    Ok(())
}
