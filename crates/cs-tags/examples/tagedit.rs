//! For tests: change many files. Input: a list with lines `from <tab> to <tab> argument <tab> argument ...`.
//! Output per line: ok / same / the reason why not, and the time in microseconds.
fn main() -> std::io::Result<()> {
    let list = std::env::args().nth(1).ok_or(std::io::ErrorKind::InvalidInput)?;
    for line in std::fs::read_to_string(list)?.lines() {
        let mut p = line.split('\t').map(String::from);
        let (Some(from), Some(to)) = (p.next(), p.next()) else { continue };
        let args: Vec<String> = p.collect();
        let b = std::fs::read(&from)?;
        if cs_tags::video::is(&b) {
            let mut f = std::io::Cursor::new(&b);
            let word = match cs_tags::Edit::from_args(&args) {
                None => "unknown".to_string(),
                Some(e) => match cs_tags::video::apply(&mut f, &e)? {
                    Ok(Some(p)) => {
                        cs_tags::video::write(&mut f, &p, &mut std::fs::File::create(&to)?)?;
                        "ok".into()
                    }
                    Ok(None) => {
                        std::fs::write(&to, &b)?;
                        "same".into()
                    }
                    Err(e) => format!("no: {e}"),
                },
            };
            println!("{word}\t0\t{to}");
            continue;
        }
        let t = std::time::Instant::now();
        let r = cs_tags::Edit::from_args(&args).map(|e| cs_tags::apply(&b, &e));
        let us = t.elapsed().as_micros();
        let word = match r {
            None => "unknown".to_string(),
            Some(Ok(Some(n))) => {
                std::fs::write(&to, n)?;
                "ok".into()
            }
            Some(Ok(None)) => {
                std::fs::write(&to, &b)?;
                "same".into()
            }
            Some(Err(e)) => format!("no: {e}"),
        };
        println!("{word}\t{us}\t{to}");
    }
    Ok(())
}
