//! Make a street file from an extract and draw a part of it:
//! `streets <in.osm.pbf> <out.streets> <lon> <lat> <level> <picture.rgba>` (900 x 600 pixels).
use cs_map::{View, streets};
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let n = |i: usize| a[i].parse::<f64>().expect("a number");
    let out = Path::new(&a[1]);
    if !out.exists() {
        let t = Instant::now();
        let r = streets::convert(Path::new(&a[0]), out, "Test", &|_| {}, &AtomicBool::new(false));
        println!("{r:?} in {:?}", t.elapsed());
    }
    println!("cannot be read: {:?}", streets::load(out.parent().expect("a folder")));
    let v = View::at(n(2), n(3), 360.0 / 256.0 / n(4).exp2()).kept(900.0, 600.0);
    for _ in 0..2 {
        let t = Instant::now();
        let px = cs_map::world().render(&v, 900, 600, 1.0).expect("a picture");
        println!("level {:.1} drawn in {:?}", v.level(), t.elapsed());
        std::fs::write(&a[5], px).expect("written");
    }
    println!("nearest: {:?}", streets::nearest(n(2), n(3), 150.0));
    let l = streets::labels(&v, 900.0, 600.0);
    println!("{} names: {:?}", l.len(), l.iter().take(8).map(|l| &l.text).collect::<Vec<_>>());
}
